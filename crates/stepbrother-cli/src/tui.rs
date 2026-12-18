use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures_util::StreamExt;
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    buffer::Buffer,
    layout::{Alignment, Constraint, Direction, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Widget, Wrap},
};
use ratatui_image::{
    Image, Resize,
    picker::{Picker, ProtocolType},
    protocol::Protocol,
};
use stepbrother_core::{ColorMode, ScanSettings, ScanSource};
use stepbrother_escl::{AdfState, Capabilities, DiscoveredScanner, EsclClient, discover};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};

use crate::{auto_source, config, content_type_extension};
use stepbrother_api::pdf::{PdfPage, assemble_pdf, jpeg_info};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceChoice {
    Auto,
    Platen,
    Adf,
    AdfDuplex,
}

const SOURCE_CHOICES: [SourceChoice; 4] = [
    SourceChoice::Auto,
    SourceChoice::Platen,
    SourceChoice::Adf,
    SourceChoice::AdfDuplex,
];

fn source_choice_label(choice: SourceChoice) -> &'static str {
    match choice {
        SourceChoice::Auto => "auto",
        SourceChoice::Platen => "platen",
        SourceChoice::Adf => "ADF",
        SourceChoice::AdfDuplex => "ADF duplex",
    }
}

fn resolve_source(choice: SourceChoice, adf_state: Option<AdfState>) -> ScanSource {
    match choice {
        SourceChoice::Auto => auto_source(adf_state),
        SourceChoice::Platen => ScanSource::Platen,
        SourceChoice::Adf => ScanSource::AdfSimplex,
        SourceChoice::AdfDuplex => ScanSource::AdfDuplex,
    }
}
const COLOR_MODES: [ColorMode; 3] = [
    ColorMode::Color,
    ColorMode::Grayscale,
    ColorMode::BlackAndWhite,
];
const PAGE_SIZES: [&str; 4] = ["a4", "a5", "letter", "legal"];
const LOG_LINES: usize = 100;
const POPUP_OPTIONS: [&str; 4] = [
    "Save as JPG",
    "Save as PDF",
    "Scan another page",
    "Discard this scan",
];
/// Cell size assumed when the terminal cannot report its font size.
/// Half-block rendering only needs a rough 1:2 ratio.
const FALLBACK_FONT_SIZE: (u16, u16) = (10, 20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Device,
    Source,
    Dpi,
    Color,
    PageSize,
    Out,
}

impl Focus {
    fn next(self) -> Self {
        match self {
            Self::Device => Self::Source,
            Self::Source => Self::Dpi,
            Self::Dpi => Self::Color,
            Self::Color => Self::PageSize,
            Self::PageSize => Self::Out,
            Self::Out => Self::Device,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::Device => Self::Out,
            Self::Source => Self::Device,
            Self::Dpi => Self::Source,
            Self::Color => Self::Dpi,
            Self::PageSize => Self::Color,
            Self::Out => Self::PageSize,
        }
    }

    fn is_text(self) -> bool {
        matches!(self, Self::Device | Self::Dpi | Self::Out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Connect,
    RefreshStatus,
    StartScan,
    CancelScan,
    Quit,
    SaveAsJpg,
    SaveAsPdf,
    ScanAnotherPage,
    DiscardCurrentScan,
    OpenInViewer,
    Discover,
    CyclePreset,
}

#[derive(Debug)]
enum ScanEvent {
    Log(String),
    PageBuffered { path: PathBuf },
    Done { pages: u32 },
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone, Copy)]
struct Popup {
    selected: usize,
}

/// Pages captured by one scan attempt, buffered in their own folder.
#[derive(Debug, Clone, Default)]
struct PageBatch {
    /// Per-scan temporary folder. Empty when the batch has no folder of its own.
    dir: PathBuf,
    pages: Vec<PathBuf>,
}

/// How well the terminal can show scanned pages inline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewMode {
    /// A pixel graphics protocol (Sixel, Kitty or iTerm2).
    High,
    /// Unicode half-block characters.
    Low,
    /// No inline image; only a text placeholder.
    Placeholder,
}

fn preview_mode_for(protocol: ProtocolType) -> PreviewMode {
    match protocol {
        ProtocolType::Sixel | ProtocolType::Kitty | ProtocolType::Iterm2 => PreviewMode::High,
        ProtocolType::Halfblocks => PreviewMode::Low,
    }
}

fn preview_mode_from_picker(picker: Option<&Picker>) -> PreviewMode {
    picker.map_or(PreviewMode::Placeholder, |picker| {
        preview_mode_for(picker.protocol_type())
    })
}

/// Inline preview attached to the completion popup, showing the pages of the
/// most recent scan. Present exactly while the popup is open for a non-empty
/// top batch.
struct PreviewState {
    /// Page index within the top batch.
    page: usize,
    /// Encoded image for the page and area in `prepared_for`.
    protocol: Option<Protocol>,
    /// Page path and image area the cached protocol was built for.
    prepared_for: Option<(PathBuf, Rect)>,
    /// Why the current page could not be shown inline, if it failed.
    error: Option<String>,
    /// Pixel size of the most recently decoded page, used to lay out the
    /// image rectangle. `None` until a page is decoded (A4 portrait assumed).
    aspect: Option<(u32, u32)>,
}

impl PreviewState {
    fn new(page: usize) -> Self {
        Self {
            page,
            protocol: None,
            prepared_for: None,
            error: None,
            aspect: None,
        }
    }

    /// Drops the cached image. The last known aspect is kept as the layout
    /// guess until the next decode replaces it.
    fn invalidate(&mut self) {
        self.protocol = None;
        self.prepared_for = None;
        self.error = None;
    }
}

struct ScanJob {
    client: EsclClient,
    capabilities: Capabilities,
    settings: ScanSettings,
    source: ScanSource,
    temp_dir: PathBuf,
    page_offset: u32,
}

struct App {
    device_input: String,
    client: Option<EsclClient>,
    capabilities: Option<Capabilities>,
    device_state: String,
    adf_state: Option<AdfState>,
    focus: Focus,
    source_idx: usize,
    color_idx: usize,
    page_size_idx: usize,
    dpi_input: String,
    out_input: String,
    log: Vec<String>,
    scan_rx: Option<mpsc::UnboundedReceiver<ScanEvent>>,
    cancel_flag: Option<Arc<AtomicBool>>,
    /// Finished scans holding pages, oldest first.
    batches: Vec<PageBatch>,
    /// Pages captured by the scan that is currently running.
    current_batch: Option<PageBatch>,
    batch_seq: u32,
    session_temp: Option<PathBuf>,
    capture_dpi: u32,
    popup: Option<Popup>,
    picker: Option<Picker>,
    preview_mode: PreviewMode,
    preview: Option<PreviewState>,
    discovery_open: bool,
    discovery_results: Vec<DiscoveredScanner>,
    discovery_selected: usize,
    discovery_rx: Option<oneshot::Receiver<Result<Vec<DiscoveredScanner>>>>,
    presets: Vec<config::PresetConfig>,
    preset_idx: usize,
}

impl App {
    fn new(initial_device: String) -> Self {
        Self {
            device_input: initial_device,
            client: None,
            capabilities: None,
            device_state: "not connected".to_owned(),
            adf_state: None,
            focus: Focus::Device,
            source_idx: 0,
            color_idx: 0,
            page_size_idx: 0,
            dpi_input: "200".to_owned(),
            out_input: config::default_output_dir().display().to_string(),
            log: vec!["StepBrother TUI. Type a scanner URL and press Enter to connect.".to_owned()],
            scan_rx: None,
            cancel_flag: None,
            batches: Vec::new(),
            current_batch: None,
            batch_seq: 0,
            session_temp: None,
            capture_dpi: 200,
            popup: None,
            picker: None,
            preview_mode: PreviewMode::Placeholder,
            preview: None,
            discovery_open: false,
            discovery_results: Vec::new(),
            discovery_selected: 0,
            discovery_rx: None,
            presets: Vec::new(),
            preset_idx: 0,
        }
    }

    fn log(&mut self, message: impl Into<String>) {
        self.log.push(message.into());
        if self.log.len() > LOG_LINES {
            let excess = self.log.len() - LOG_LINES;
            self.log.drain(..excess);
        }
    }

    fn busy(&self) -> bool {
        self.scan_rx.is_some()
    }

    fn is_text_focus(&self) -> bool {
        self.focus.is_text()
    }

    fn apply_next_preset(&mut self) {
        if self.presets.is_empty() {
            self.log("No presets defined in the config file.");
            return;
        }
        let preset = self.presets[self.preset_idx % self.presets.len()].clone();
        self.preset_idx += 1;

        if let Some(device_url) = &preset.device_url {
            self.device_input = device_url.clone();
        }
        if let Some(source) = preset.source.as_deref() {
            match source.trim().to_ascii_lowercase().as_str() {
                "auto" => self.source_idx = 0,
                "platen" => self.source_idx = 1,
                "adf" => self.source_idx = 2,
                "adf-duplex" | "adf_duplex" => self.source_idx = 3,
                other => self.log(format!(
                    "Preset '{}': invalid source '{other}', kept.",
                    preset.name
                )),
            }
        }
        if let Some(dpi) = preset.dpi {
            self.dpi_input = dpi.to_string();
        }
        if let Some(color) = preset.color.as_deref() {
            match color.trim().to_ascii_lowercase().as_str() {
                "color" => self.color_idx = 0,
                "grayscale" => self.color_idx = 1,
                "black-and-white" | "black_and_white" => self.color_idx = 2,
                other => self.log(format!(
                    "Preset '{}': invalid color '{other}', kept.",
                    preset.name
                )),
            }
        }
        if let Some(page_size) = preset.page_size.as_deref() {
            match PAGE_SIZES
                .iter()
                .position(|item| item.eq_ignore_ascii_case(page_size.trim()))
            {
                Some(position) => self.page_size_idx = position,
                None => self.log(format!(
                    "Preset '{}': invalid page_size '{page_size}', kept.",
                    preset.name
                )),
            }
        }
        if let Some(output_dir) = &preset.output_dir {
            self.out_input = output_dir.clone();
        }
        self.log(format!("Applied preset '{}'.", preset.name));
    }

    fn handle_discovery_key(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Esc => {
                self.discovery_open = false;
                None
            }
            KeyCode::Up => {
                cycle(
                    &mut self.discovery_selected,
                    self.discovery_results.len(),
                    false,
                );
                None
            }
            KeyCode::Down => {
                cycle(
                    &mut self.discovery_selected,
                    self.discovery_results.len(),
                    true,
                );
                None
            }
            KeyCode::Enter => {
                self.apply_discovery_selection();
                self.discovery_open = false;
                None
            }
            KeyCode::Char('q') | KeyCode::Char('c')
                if key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                Some(Action::Quit)
            }
            _ => None,
        }
    }

    fn apply_discovery_selection(&mut self) -> bool {
        let Some(scanner) = self.discovery_results.get(self.discovery_selected) else {
            return false;
        };
        self.device_input = scanner.base_url();
        self.focus = Focus::Device;
        self.log(format!(
            "Selected {}. Press Enter in the device field to connect.",
            scanner.name
        ));
        true
    }

    fn start_discovery(&mut self) {
        if self.discovery_rx.is_some() {
            return;
        }
        self.discovery_results.clear();
        self.discovery_selected = 0;
        let (tx, rx) = oneshot::channel();
        self.discovery_rx = Some(rx);
        self.log("Searching passively for eSCL scanners (5s, no device contacted)...");
        tokio::spawn(async move {
            let result =
                match tokio::task::spawn_blocking(|| discover(Duration::from_secs(5))).await {
                    Ok(result) => result.map_err(anyhow::Error::from),
                    Err(error) => Err(anyhow::anyhow!("discovery task failed: {error}")),
                };
            let _ = tx.send(result);
        });
    }

    fn handle_popup_key(&mut self, key: KeyEvent) -> Option<Action> {
        let altgr = key.modifiers.contains(KeyModifiers::CONTROL)
            && key.modifiers.contains(KeyModifiers::ALT);
        if key.modifiers.contains(KeyModifiers::CONTROL) && !altgr {
            return match key.code {
                KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Char('c') => Some(Action::Quit),
                _ => None,
            };
        }

        match key.code {
            KeyCode::Esc => Some(Action::DiscardCurrentScan),
            KeyCode::Up => {
                if let Some(popup) = &mut self.popup {
                    cycle(&mut popup.selected, POPUP_OPTIONS.len(), false);
                }
                None
            }
            KeyCode::Down => {
                if let Some(popup) = &mut self.popup {
                    cycle(&mut popup.selected, POPUP_OPTIONS.len(), true);
                }
                None
            }
            KeyCode::Enter => self.popup.map(|popup| match popup.selected {
                0 => Action::SaveAsJpg,
                1 => Action::SaveAsPdf,
                2 => Action::ScanAnotherPage,
                _ => Action::DiscardCurrentScan,
            }),
            KeyCode::Left => {
                self.move_preview(false);
                None
            }
            KeyCode::Right => {
                self.move_preview(true);
                None
            }
            KeyCode::Char('o') | KeyCode::Char('O') => Some(Action::OpenInViewer),
            _ => None,
        }
    }

    /// Moves the preview one page, clamped to the pages of the top batch.
    fn move_preview(&mut self, forward: bool) {
        let len = self.top_batch_len();
        let Some(preview) = &mut self.preview else {
            return;
        };
        let last = len.saturating_sub(1);
        let target = if forward {
            (preview.page + 1).min(last)
        } else {
            preview.page.saturating_sub(1)
        };
        if target != preview.page {
            preview.page = target;
            preview.invalidate();
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        if key.kind == KeyEventKind::Release {
            return None;
        }

        if self.discovery_open {
            return self.handle_discovery_key(key);
        }

        if self.popup.is_some() {
            return self.handle_popup_key(key);
        }

        // AltGr sends CONTROL|ALT together on Windows Latin layouts.
        // Treat that combination as text input, not as a shortcut.
        let altgr = key.modifiers.contains(KeyModifiers::CONTROL)
            && key.modifiers.contains(KeyModifiers::ALT);
        if key.modifiers.contains(KeyModifiers::CONTROL) && !altgr {
            return match key.code {
                KeyCode::Char('s') | KeyCode::Char('S') => Some(Action::StartScan),
                KeyCode::Char('r') | KeyCode::Char('R') => Some(Action::RefreshStatus),
                KeyCode::Char('d') | KeyCode::Char('D') => Some(Action::Discover),
                KeyCode::Char('p') | KeyCode::Char('P') => Some(Action::CyclePreset),
                KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Char('c') => Some(Action::Quit),
                _ => None,
            };
        }

        match key.code {
            KeyCode::Esc => {
                if self.busy() {
                    Some(Action::CancelScan)
                } else {
                    Some(Action::Quit)
                }
            }
            KeyCode::Tab => {
                self.focus = self.focus.next();
                None
            }
            KeyCode::BackTab => {
                self.focus = self.focus.prev();
                None
            }
            KeyCode::Enter => match self.focus {
                Focus::Device => Some(Action::Connect),
                Focus::Dpi | Focus::Out => Some(Action::StartScan),
                _ => {
                    self.cycle_focused(true);
                    None
                }
            },
            KeyCode::Left => {
                self.cycle_focused(false);
                None
            }
            KeyCode::Right | KeyCode::Down => {
                self.cycle_focused(true);
                None
            }
            KeyCode::Up => {
                self.cycle_focused(false);
                None
            }
            KeyCode::Backspace => {
                self.pop_char();
                None
            }
            KeyCode::Char(ch) => {
                if self.is_text_focus()
                    && (!key.modifiers.contains(KeyModifiers::CONTROL) || altgr)
                    && (!key.modifiers.contains(KeyModifiers::ALT) || altgr)
                {
                    self.push_char(ch);
                }
                None
            }
            _ => None,
        }
    }

    fn push_char(&mut self, ch: char) {
        match self.focus {
            Focus::Device => self.device_input.push(ch),
            Focus::Dpi => self.dpi_input.push(ch),
            Focus::Out => self.out_input.push(ch),
            _ => {}
        }
    }

    fn pop_char(&mut self) {
        match self.focus {
            Focus::Device => {
                self.device_input.pop();
            }
            Focus::Dpi => {
                self.dpi_input.pop();
            }
            Focus::Out => {
                self.out_input.pop();
            }
            _ => {}
        }
    }

    fn cycle_focused(&mut self, forward: bool) {
        match self.focus {
            Focus::Source => cycle(&mut self.source_idx, SOURCE_CHOICES.len(), forward),
            Focus::Color => cycle(&mut self.color_idx, COLOR_MODES.len(), forward),
            Focus::PageSize => cycle(&mut self.page_size_idx, PAGE_SIZES.len(), forward),
            _ => {}
        }
    }

    fn build_scan_job(&mut self) -> Option<ScanJob> {
        let (Some(client), Some(capabilities)) = (self.client.clone(), self.capabilities.clone())
        else {
            self.log("Connect to a scanner first (Enter in the device field).");
            return None;
        };

        let dpi = match self.dpi_input.trim().parse::<u32>() {
            Ok(value) if value > 0 => value,
            _ => {
                self.log("DPI must be a positive number.");
                return None;
            }
        };

        self.capture_dpi = dpi;

        let choice = SOURCE_CHOICES[self.source_idx];
        let source = resolve_source(choice, self.adf_state);
        if choice == SourceChoice::Auto {
            self.log(format!(
                "Auto source: using {} (ADF state: {:?}).",
                source_label(source),
                self.adf_state
            ));
        }
        // Pages are always captured as JPEG; the user picks the final
        // format (JPG files or an assembled PDF) when the scan finishes.
        let settings = ScanSettings {
            source,
            resolution_dpi: dpi,
            color_mode: COLOR_MODES[self.color_idx],
            page_size: PAGE_SIZES[self.page_size_idx].to_owned(),
            output_format: "jpeg".to_owned(),
        };

        Some(ScanJob {
            client,
            capabilities,
            settings,
            source,
            temp_dir: PathBuf::new(),
            page_offset: 0,
        })
    }

    fn start_scan(&mut self) {
        if self.busy() {
            self.log("A scan is already running.");
            return;
        }
        let Some(mut job) = self.build_scan_job() else {
            return;
        };

        let session_dir = match &self.session_temp {
            Some(dir) => dir.clone(),
            None => {
                let dir = scan_temp_dir();
                if let Err(error) = std::fs::create_dir_all(&dir) {
                    self.log(format!(
                        "Failed to create the temporary scan folder: {error}"
                    ));
                    return;
                }
                self.session_temp = Some(dir.clone());
                dir
            }
        };
        // Each scan attempt buffers into its own folder so it can be
        // discarded on its own.
        self.batch_seq += 1;
        let batch_dir = session_dir.join(format!("batch-{}", self.batch_seq));
        if let Err(error) = std::fs::create_dir_all(&batch_dir) {
            self.log(format!(
                "Failed to create the temporary scan folder: {error}"
            ));
            return;
        }
        self.current_batch = Some(PageBatch {
            dir: batch_dir.clone(),
            pages: Vec::new(),
        });
        job.temp_dir = batch_dir;
        job.page_offset = 1;

        let (tx, rx) = mpsc::unbounded_channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.log(format!(
            "Starting scan: {} at {} dpi (capturing JPEG).",
            source_label(job.source),
            job.settings.resolution_dpi,
        ));
        self.scan_rx = Some(rx);
        self.cancel_flag = Some(Arc::clone(&cancel));
        tokio::spawn(run_scan(job, cancel, tx));
    }

    fn output_dir(&self) -> Option<PathBuf> {
        let out = self.out_input.trim();
        if out.is_empty() {
            None
        } else {
            Some(PathBuf::from(out))
        }
    }

    /// Number of pages held across all finished scans.
    fn held_page_count(&self) -> usize {
        self.batches.iter().map(|batch| batch.pages.len()).sum()
    }

    /// Number of pages in the most recent finished scan.
    fn top_batch_len(&self) -> usize {
        self.batches.last().map_or(0, |batch| batch.pages.len())
    }

    /// All held pages, in capture order.
    fn all_pages(&self) -> Vec<PathBuf> {
        self.batches
            .iter()
            .flat_map(|batch| batch.pages.iter().cloned())
            .collect()
    }

    /// Path of the page currently shown in the preview, if any.
    fn preview_page_path(&self) -> Option<PathBuf> {
        let preview = self.preview.as_ref()?;
        self.batches.last()?.pages.get(preview.page).cloned()
    }

    /// Drops every held page, the session temp folder and any open dialog.
    fn clear_all_pages(&mut self) {
        if let Some(dir) = self.session_temp.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
        self.batches.clear();
        self.current_batch = None;
        self.popup = None;
        self.preview = None;
    }

    /// Drops only the most recent scan and returns to the earlier ones.
    fn discard_current_scan(&mut self) {
        self.preview = None;
        if let Some(batch) = self.batches.pop() {
            remove_batch_dir(&batch.dir);
            self.log(format!(
                "Discarded this scan ({} page(s)).",
                batch.pages.len()
            ));
        }
        if self.batches.is_empty() {
            self.clear_all_pages();
        } else {
            self.show_top_batch_popup();
            self.log(format!(
                "Earlier scans still held: {} page(s).",
                self.held_page_count()
            ));
        }
    }

    /// Opens the completion popup for the most recent scan, with its first
    /// page attached as the inline preview.
    fn show_top_batch_popup(&mut self) {
        if self.top_batch_len() == 0 {
            self.popup = None;
            self.preview = None;
            return;
        }
        self.popup = Some(Popup { selected: 0 });
        self.preview = Some(PreviewState::new(0));
    }

    /// Builds the inline image for the current preview page when the page
    /// or the drawing area changed. Returns whether the cache was rebuilt.
    fn prepare_preview(&mut self, frame_area: Rect) -> bool {
        let Some(path) = self.preview_page_path() else {
            return false;
        };
        let font_size = self.preview_font_size();
        let caption = self.preview_caption();
        let Some(preview) = &mut self.preview else {
            return false;
        };
        let guess = popup_layout(frame_area, preview.aspect, font_size, &caption).image;
        if preview.prepared_for.as_ref() == Some(&(path.clone(), guess)) {
            return false;
        }

        preview.invalidate();
        let mut rect = guess;
        if let Some(picker) = &self.picker {
            // Decode first so the image rectangle follows the page's real
            // aspect ratio; the cache key then stays stable on later frames.
            match decode_page(&path) {
                Ok(image) => {
                    preview.aspect = Some((image.width(), image.height()));
                    rect = popup_layout(frame_area, preview.aspect, font_size, &caption).image;
                    if rect.width > 0 && rect.height > 0 {
                        match picker.new_protocol(image, rect, Resize::Scale(None)) {
                            Ok(protocol) => preview.protocol = Some(protocol),
                            Err(error) => preview.error = Some(error.to_string()),
                        }
                    }
                }
                Err(error) => preview.error = Some(error),
            }
        }
        preview.prepared_for = Some((path, rect));
        true
    }

    /// Caption for the current preview page, as drawn under the image.
    fn preview_caption(&self) -> String {
        let page = self.preview.as_ref().map_or(0, |preview| preview.page);
        popup_caption(
            page,
            self.top_batch_len(),
            self.preview_mode == PreviewMode::Low,
        )
    }

    /// Terminal cell size in pixels used for preview layout.
    fn preview_font_size(&self) -> (u16, u16) {
        self.picker
            .as_ref()
            .map_or(FALLBACK_FONT_SIZE, Picker::font_size)
    }

    fn open_preview_in_viewer(&mut self) {
        let Some(path) = self.preview_page_path() else {
            return;
        };
        match open_in_viewer(&path) {
            Ok(()) => self.log("Opened page in system viewer."),
            Err(error) => self.log(format!("Failed to open the system viewer: {error:#}")),
        }
    }

    fn scan_another_page(&mut self) {
        self.popup = None;
        self.preview = None;
        self.log(format!(
            "Keeping {} page(s); scanning another page.",
            self.held_page_count()
        ));
    }

    fn finalize_jpg(&mut self) {
        let Some(dir) = self.output_dir() else {
            self.log("Output folder is empty.");
            return;
        };
        if let Err(error) = std::fs::create_dir_all(&dir) {
            self.log(format!("Failed to create {}: {error}", dir.display()));
            return;
        }

        let pages = self.all_pages();
        let destination = if pages.len() == 1 {
            let only = &pages[0];
            let dest = unused_file_path(&dir, "scan", &page_extension(only));
            match std::fs::copy(only, &dest) {
                Ok(_) => dest,
                Err(error) => {
                    self.log(format!("Failed to save {}: {error}", dest.display()));
                    return;
                }
            }
        } else {
            let folder = unused_dir_path(&dir, "scan");
            if let Err(error) = std::fs::create_dir_all(&folder) {
                self.log(format!("Failed to create {}: {error}", folder.display()));
                return;
            }
            for (index, page) in pages.iter().enumerate() {
                let dest = folder.join(format!("page-{}.{}", index + 1, page_extension(page)));
                if let Err(error) = std::fs::copy(page, &dest) {
                    self.log(format!("Failed to save {}: {error}", dest.display()));
                    return;
                }
            }
            folder
        };

        self.log(format!(
            "Saved {} page(s) to {}",
            pages.len(),
            destination.display()
        ));
        self.clear_all_pages();
    }

    fn finalize_pdf(&mut self) {
        let Some(dir) = self.output_dir() else {
            self.log("Output folder is empty.");
            return;
        };
        if let Err(error) = std::fs::create_dir_all(&dir) {
            self.log(format!("Failed to create {}: {error}", dir.display()));
            return;
        }

        let dest = unused_file_path(&dir, "scan", "pdf");
        let page_paths = self.all_pages();
        let write_result = (|| -> Result<()> {
            if page_paths.len() == 1 {
                let bytes = std::fs::read(&page_paths[0])?;
                if bytes.starts_with(b"%PDF") {
                    std::fs::write(&dest, bytes)?;
                    return Ok(());
                }
            }
            let mut pages = Vec::with_capacity(page_paths.len());
            let mut buffers = Vec::with_capacity(page_paths.len());
            for path in &page_paths {
                let bytes = std::fs::read(path)?;
                let info = jpeg_info(&bytes)
                    .with_context(|| format!("{} is not a JPEG page", path.display()))?;
                buffers.push(bytes);
                pages.push((buffers.len() - 1, info));
            }
            let pdf_pages: Vec<PdfPage<'_>> = pages
                .iter()
                .map(|&(index, info)| PdfPage {
                    jpeg: &buffers[index],
                    width: info.width,
                    height: info.height,
                    components: info.components,
                })
                .collect();
            let document = assemble_pdf(&pdf_pages, self.capture_dpi)?;
            std::fs::write(&dest, document)?;
            Ok(())
        })();

        match write_result {
            Ok(()) => {
                self.log(format!(
                    "Saved {} page(s) to {}",
                    page_paths.len(),
                    dest.display()
                ));
                self.clear_all_pages();
            }
            Err(error) => {
                self.log(format!("Failed to assemble PDF: {error:#}"));
            }
        }
    }

    fn request_cancel(&mut self) {
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::SeqCst);
        }
        self.log("Cancelling scan...");
    }

    fn finish_scan(&mut self) {
        self.scan_rx = None;
        self.cancel_flag = None;
    }
}

fn scan_temp_dir() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!("stepbrother-tui-{}-{nanos}", std::process::id()))
}

/// Removes a per-scan folder, ignoring errors (it may already be gone).
fn remove_batch_dir(dir: &Path) {
    if !dir.as_os_str().is_empty() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Decodes a buffered page image.
fn decode_page(path: &Path) -> Result<image::DynamicImage, String> {
    image::ImageReader::open(path)
        .map_err(|error| error.to_string())?
        .with_guessed_format()
        .map_err(|error| error.to_string())?
        .decode()
        .map_err(|error| error.to_string())
}

/// Whether it is reasonably safe to query the terminal for graphics support.
///
/// The query reads terminal replies from stdin on a helper thread. If stdin or
/// stdout is redirected, or the terminal never replies, that thread stays
/// blocked and consumes key presses, so both streams must be terminals. The
/// classic Windows console host does not answer the query either, so on
/// Windows only terminals known to reply are queried.
fn should_query_terminal() -> bool {
    if is_dumb_term(std::env::var_os("TERM").as_deref()) {
        return false;
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return false;
    }
    if cfg!(windows) {
        let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        set("WT_SESSION") || set("TERM_PROGRAM")
    } else {
        true
    }
}

/// Whether `TERM` names a dumb terminal, which never answers the query.
fn is_dumb_term(term: Option<&OsStr>) -> bool {
    term.and_then(OsStr::to_str)
        .is_some_and(|value| value.eq_ignore_ascii_case("dumb"))
}

/// Detects terminal graphics support, falling back to half-block characters.
/// Never fails: an unusable terminal query only lowers the preview quality.
fn build_picker() -> Option<Picker> {
    if should_query_terminal() {
        if let Ok(picker) = Picker::from_query_stdio() {
            return Some(picker);
        }
    }
    let mut picker = Picker::from_fontsize(FALLBACK_FONT_SIZE);
    picker.set_protocol_type(ProtocolType::Halfblocks);
    Some(picker)
}

fn preview_mode_log(mode: PreviewMode) -> &'static str {
    match mode {
        PreviewMode::High => "Image preview: high (terminal graphics).",
        PreviewMode::Low => "Image preview: low (half-block characters).",
        PreviewMode::Placeholder => "Image preview: unavailable (no terminal graphics).",
    }
}

/// Arguments for the viewer program.
#[derive(Debug, PartialEq, Eq)]
enum ViewerArgs {
    /// Regular arguments, quoted by the standard library.
    Args(Vec<OsString>),
    /// A pre-quoted command line passed verbatim (Windows `cmd` only).
    Raw(OsString),
}

/// Pre-quoted `cmd` arguments that open `path` with `start`.
///
/// Quoting the path keeps `cmd` from interpreting `&`, `^` and spaces in it;
/// Windows paths cannot contain `"`. The empty quoted argument is the window
/// title expected by `start`.
fn windows_start_arg(path: &Path) -> OsString {
    let mut arg = OsString::from("/C start \"\" \"");
    arg.push(path.as_os_str());
    arg.push("\"");
    arg
}

/// Program and arguments that open `path` in the system's default viewer.
fn viewer_command(path: &Path) -> Result<(&'static str, ViewerArgs)> {
    if cfg!(target_os = "windows") {
        Ok(("cmd", ViewerArgs::Raw(windows_start_arg(path))))
    } else if cfg!(target_os = "macos") {
        Ok(("open", ViewerArgs::Args(vec![path.into()])))
    } else if cfg!(target_os = "linux") {
        Ok(("xdg-open", ViewerArgs::Args(vec![path.into()])))
    } else {
        bail!("opening files in a viewer is not supported on this system")
    }
}

/// Opens `path` in the system's default viewer without waiting for it.
fn open_in_viewer(path: &Path) -> Result<()> {
    let (program, args) = viewer_command(path)?;
    let mut command = Command::new(program);
    match args {
        ViewerArgs::Args(args) => {
            command.args(args);
        }
        ViewerArgs::Raw(raw) => {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.raw_arg(raw);
            }
            #[cfg(not(windows))]
            {
                drop(raw);
                bail!("raw command lines are only supported on Windows");
            }
        }
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to start {program}"))?;
    // Reap the launcher in the background so repeated opens leave no zombies.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn page_extension(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "jpg".to_owned())
}

fn unused_file_path(dir: &Path, stem: &str, extension: &str) -> PathBuf {
    let mut n = 1_u32;
    loop {
        let candidate = dir.join(format!("{stem}-{n}.{extension}"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

fn unused_dir_path(dir: &Path, stem: &str) -> PathBuf {
    let mut n = 1_u32;
    loop {
        let candidate = dir.join(format!("{stem}-{n}"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

fn cycle(idx: &mut usize, len: usize, forward: bool) {
    if len == 0 {
        return;
    }
    *idx = if forward {
        (*idx + 1) % len
    } else {
        (*idx + len - 1) % len
    };
}

fn source_label(source: ScanSource) -> &'static str {
    match source {
        ScanSource::Platen => "platen",
        ScanSource::AdfSimplex => "ADF",
        ScanSource::AdfDuplex => "ADF duplex",
    }
}

fn color_label(color: ColorMode) -> &'static str {
    match color {
        ColorMode::Color => "color",
        ColorMode::Grayscale => "grayscale",
        ColorMode::BlackAndWhite => "black-and-white",
    }
}

/// Runs the interactive terminal UI until the user quits.
pub(crate) async fn run(device: Option<String>) -> Result<()> {
    let saved = config::load();
    let initial = device
        .filter(|value| !value.trim().is_empty())
        .or_else(|| saved.device_url.clone())
        .unwrap_or_default();
    let mut app = App::new(initial);
    app.presets = saved.presets;

    enable_raw_mode().context("failed to enable terminal raw mode")?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).context("failed to enter alternate screen")?;

    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        original_hook(info);
    }));

    // The graphics query must run after entering the alternate screen and
    // before the event loop starts reading terminal events.
    app.picker = build_picker();
    app.preview_mode = preview_mode_from_picker(app.picker.as_ref());
    app.log(preview_mode_log(app.preview_mode));

    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend).context("failed to create terminal")?;
    let result = event_loop(&mut terminal, &mut app).await;

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
    // Discard the custom hook installed above, restoring the default one.
    let _ = std::panic::take_hook();

    result
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> Result<()> {
    loop {
        if app.popup.is_some() {
            let size = terminal.size()?;
            let frame_area = Rect::new(0, 0, size.width, size.height);
            if app.prepare_preview(frame_area) {
                // Graphics protocols may leave pixels behind that ratatui's
                // cell diff does not know about; force a full repaint.
                terminal.clear()?;
            }
        }
        terminal.draw(|frame| draw(frame, app))?;
        poll_discovery(app);
        drain_scan_events(app);

        let image_was_shown = app.popup.is_some()
            && app
                .preview
                .as_ref()
                .is_some_and(|preview| preview.protocol.is_some());
        let mut action = None;
        if event::poll(Duration::from_millis(100))? {
            match event::read()? {
                Event::Key(key) => action = app.handle_key(key),
                Event::Resize(_, _) => {
                    if let Some(preview) = &mut app.preview {
                        preview.invalidate();
                    }
                }
                _ => {}
            }
        }

        match action {
            Some(Action::Quit) => {
                if app.busy() {
                    app.request_cancel();
                    continue;
                }
                app.clear_all_pages();
                break;
            }
            Some(Action::Connect) => connect(app).await,
            Some(Action::RefreshStatus) => refresh_status(app).await,
            Some(Action::StartScan) => {
                refresh_status(app).await;
                app.start_scan();
            }
            Some(Action::CancelScan) => app.request_cancel(),
            Some(Action::SaveAsJpg) => app.finalize_jpg(),
            Some(Action::SaveAsPdf) => app.finalize_pdf(),
            Some(Action::ScanAnotherPage) => {
                app.scan_another_page();
                refresh_status(app).await;
                app.start_scan();
            }
            Some(Action::DiscardCurrentScan) => app.discard_current_scan(),
            Some(Action::OpenInViewer) => app.open_preview_in_viewer(),
            Some(Action::Discover) => {
                app.discovery_open = true;
                app.start_discovery();
            }
            Some(Action::CyclePreset) => app.apply_next_preset(),
            None => {}
        }

        if image_was_shown && app.popup.is_none() {
            // Remove any inline graphics left by the closed popup.
            terminal.clear()?;
        }

        drain_scan_events(app);
    }
    Ok(())
}

async fn connect(app: &mut App) {
    let url = app.device_input.trim().to_owned();
    if url.is_empty() {
        app.log("Device URL is empty.");
        return;
    }

    let client = match EsclClient::new(&url) {
        Ok(client) => client,
        Err(error) => {
            app.log(format!("Invalid scanner URL: {error}"));
            return;
        }
    };

    match client.capabilities().await {
        Ok(capabilities) => {
            app.log(format!("Connected to {}.", capabilities.make_and_model));
            // Reload first so presets in the file are preserved.
            let mut saved = config::load();
            saved.device_url = Some(client.base_url().to_string());
            match config::save(&saved) {
                Ok(()) => app.log("Device URL saved to the config file."),
                Err(error) => app.log(format!("Warning: could not save config: {error:#}")),
            }
            app.client = Some(client);
            app.capabilities = Some(capabilities);
            refresh_status(app).await;
        }
        Err(error) => {
            app.log(format!("Failed to read scanner capabilities: {error}"));
        }
    }
}

async fn refresh_status(app: &mut App) {
    let Some(client) = app.client.clone() else {
        app.log("Not connected.");
        return;
    };
    match client.status().await {
        Ok(status) => {
            app.adf_state = status.adf_state;
            app.device_state = format!("{:?}", status.state);
            if let Some(adf_state) = status.adf_state {
                app.device_state = format!("{} (ADF: {adf_state:?})", app.device_state);
            }
            app.log(format!("Status: {}", app.device_state));
        }
        Err(error) => {
            app.log(format!("Failed to read scanner status: {error}"));
        }
    }
}

fn poll_discovery(app: &mut App) {
    let Some(mut rx) = app.discovery_rx.take() else {
        return;
    };
    match rx.try_recv() {
        Ok(Ok(found)) => {
            app.log(format!("Discovery found {} scanner(s).", found.len()));
            app.discovery_results = found;
            app.discovery_selected = 0;
        }
        Ok(Err(error)) => {
            app.log(format!("Discovery failed: {error:#}"));
        }
        Err(oneshot::error::TryRecvError::Empty) => {
            app.discovery_rx = Some(rx);
        }
        Err(oneshot::error::TryRecvError::Closed) => {
            app.log("Discovery stopped unexpectedly.");
        }
    }
}

fn drain_scan_events(app: &mut App) {
    let Some(mut rx) = app.scan_rx.take() else {
        return;
    };
    let mut finished = false;
    loop {
        match rx.try_recv() {
            Ok(ScanEvent::Log(message)) => app.log(message),
            Ok(ScanEvent::PageBuffered { path }) => {
                let batch = app.current_batch.get_or_insert_with(PageBatch::default);
                batch.pages.push(path);
                let in_batch = batch.pages.len();
                let total = app.held_page_count() + in_batch;
                app.log(format!("Captured page {in_batch} ({total} buffered)."));
            }
            Ok(ScanEvent::Done { pages }) => {
                app.log(format!("Batch finished: {pages} new page(s)."));
                if app
                    .current_batch
                    .as_ref()
                    .is_none_or(|batch| batch.pages.is_empty())
                {
                    app.log("The scanner returned no pages.");
                }
                finished = true;
                break;
            }
            Ok(ScanEvent::Cancelled) => {
                app.log("Scan cancelled.");
                finished = true;
                break;
            }
            Ok(ScanEvent::Failed(message)) => {
                app.log(format!("Scan failed: {message}"));
                finished = true;
                break;
            }
            Err(mpsc::error::TryRecvError::Empty) => break,
            Err(mpsc::error::TryRecvError::Disconnected) => {
                finished = true;
                break;
            }
        }
    }
    if !finished {
        app.scan_rx = Some(rx);
    } else {
        app.finish_scan();
        match app.current_batch.take() {
            Some(batch) if !batch.pages.is_empty() => app.batches.push(batch),
            Some(empty) => remove_batch_dir(&empty.dir),
            None => {}
        }
        if !app.batches.is_empty() {
            app.show_top_batch_popup();
        }
    }
}

async fn run_scan(job: ScanJob, cancel: Arc<AtomicBool>, events: mpsc::UnboundedSender<ScanEvent>) {
    let ScanJob {
        client,
        capabilities,
        settings,
        source: _,
        temp_dir,
        page_offset,
    } = job;

    let job_url = match client
        .start_scan_with_capabilities(&capabilities, &settings)
        .await
    {
        Ok(url) => url,
        Err(error) => {
            let _ = events.send(ScanEvent::Failed(format!(
                "failed to create scan job: {error}"
            )));
            return;
        }
    };
    let _ = events.send(ScanEvent::Log(format!("Job: {job_url}")));

    let mut page = 1_u32;
    loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = client.cancel(&job_url).await;
            let _ = events.send(ScanEvent::Cancelled);
            return;
        }

        match client.next_document(&job_url).await {
            Ok(Some(mut document)) => {
                let extension = match content_type_extension(&document.content_type) {
                    Some(extension) => {
                        if extension != "jpg" {
                            let _ = events.send(ScanEvent::Log(format!(
                                "Warning: scanner returned {} instead of jpeg; buffering with .{extension} extension",
                                document.content_type,
                            )));
                        }
                        extension
                    }
                    None => "jpg",
                };
                let path = temp_dir.join(format!("page-{}.{extension}", page_offset + page - 1));
                match save_page(&mut document, &path, &cancel).await {
                    Ok(_bytes) => {
                        let _ = events.send(ScanEvent::PageBuffered { path });
                        page += 1;
                    }
                    Err(error) => {
                        let _ = client.cancel(&job_url).await;
                        let _ = tokio::fs::remove_file(&path).await;
                        if cancel.load(Ordering::SeqCst) {
                            let _ = events.send(ScanEvent::Cancelled);
                        } else {
                            let _ = events.send(ScanEvent::Failed(format!("{error:#}")));
                        }
                        return;
                    }
                }
            }
            Ok(None) => break,
            Err(error) => {
                let _ = client.cancel(&job_url).await;
                let _ = events.send(ScanEvent::Failed(format!(
                    "failed while fetching the next page: {error}"
                )));
                return;
            }
        }
    }

    if let Err(error) = client.cancel(&job_url).await {
        let _ = events.send(ScanEvent::Log(format!(
            "Warning: failed to cancel scan job: {error}"
        )));
    }

    let _ = events.send(ScanEvent::Done { pages: page - 1 });
}

async fn save_page(
    document: &mut stepbrother_core::DocumentStream,
    path: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<u64> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent)
                .await
                .with_context(|| format!("failed to create directory {}", parent.display()))?;
        }
    }

    let mut file = tokio::fs::File::create(path)
        .await
        .with_context(|| format!("failed to create {}", path.display()))?;
    let mut bytes = 0_u64;
    while let Some(chunk) = document.stream.next().await {
        if cancel.load(Ordering::SeqCst) {
            bail!("scan cancelled by user");
        }
        let chunk = chunk.context("failed while reading scan data")?;
        bytes += chunk.len() as u64;
        file.write_all(&chunk)
            .await
            .with_context(|| format!("failed to write {}", path.display()))?;
    }
    file.flush()
        .await
        .with_context(|| format!("failed to flush {}", path.display()))?;

    Ok(bytes)
}

fn panel<'a>(title: &'a str, focused: bool) -> Block<'a> {
    let style = if focused {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default()
    };
    Block::default()
        .borders(Borders::ALL)
        .title(title.to_owned())
        .border_style(style)
}

fn draw(frame: &mut ratatui::Frame, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(8),
            Constraint::Length(3),
        ])
        .split(frame.area());

    let header = Paragraph::new("StepBrother - terminal UI")
        .style(Style::default().add_modifier(Modifier::BOLD))
        .block(Block::default().borders(Borders::ALL));
    frame.render_widget(header, chunks[0]);

    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .split(chunks[1]);

    let left = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(5), Constraint::Min(0)])
        .split(body[0]);

    let device_block = panel("Scanner device", app.focus == Focus::Device);
    let device_inner = device_block.inner(left[0]);
    let device_text = vec![
        Line::from(if app.device_input.is_empty() {
            Span::styled(
                "(scanner URL, for example http://192.0.2.50)",
                Style::default().fg(Color::DarkGray),
            )
        } else {
            Span::raw(app.device_input.clone())
        }),
        Line::from(format!("State: {}", app.device_state)),
        Line::from("Enter: connect"),
    ];
    frame.render_widget(
        Paragraph::new(device_text)
            .block(device_block)
            .wrap(Wrap { trim: true }),
        left[0],
    );
    if app.focus == Focus::Device && device_inner.width > 1 {
        let x = (device_inner.x + app.device_input.chars().count() as u16)
            .min(device_inner.x + device_inner.width - 1);
        frame.set_cursor_position(Position {
            x,
            y: device_inner.y,
        });
    }

    let rows: [(&str, String); 5] = [
        (
            "Source",
            source_choice_label(SOURCE_CHOICES[app.source_idx]).to_owned(),
        ),
        ("DPI", app.dpi_input.clone()),
        ("Color", color_label(COLOR_MODES[app.color_idx]).to_owned()),
        ("Page size", PAGE_SIZES[app.page_size_idx].to_owned()),
        ("Output folder", app.out_input.clone()),
    ];
    let focuses = [
        Focus::Source,
        Focus::Dpi,
        Focus::Color,
        Focus::PageSize,
        Focus::Out,
    ];
    let settings_lines: Vec<Line> = rows
        .iter()
        .zip(focuses)
        .map(|((label, value), focus)| {
            let marker = if focus == app.focus { "> " } else { "  " };
            let text = format!("{marker}{label}: {value}");
            if focus == app.focus {
                Line::from(Span::styled(
                    text,
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(text)
            }
        })
        .collect();
    frame.render_widget(
        Paragraph::new(settings_lines)
            .block(panel("Scan settings", app.focus != Focus::Device))
            .wrap(Wrap { trim: true }),
        left[1],
    );

    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(5)])
        .split(body[1]);

    frame.render_widget(
        Paragraph::new(capabilities_lines(app))
            .block(panel("Capabilities", false))
            .wrap(Wrap { trim: true }),
        right[0],
    );

    let status_lines = vec![
        Line::from(format!("State: {}", app.device_state)),
        Line::from("Ctrl+R: refresh status"),
        Line::from(if app.busy() {
            "Scan running (Esc cancels)"
        } else {
            "Ready"
        }),
    ];
    frame.render_widget(
        Paragraph::new(status_lines)
            .block(panel("Scanner status", false))
            .wrap(Wrap { trim: true }),
        right[1],
    );

    let visible_from = app.log.len().saturating_sub(6);
    let log_lines: Vec<Line> = app.log[visible_from..]
        .iter()
        .map(|line| Line::from(line.clone()))
        .collect();
    frame.render_widget(
        Paragraph::new(log_lines)
            .block(panel("Activity log", false))
            .wrap(Wrap { trim: true }),
        chunks[2],
    );

    let footer = Paragraph::new(
        "Tab: next field | Enter: connect / confirm | Left/Right: change value | Ctrl+S: scan | Ctrl+R: refresh | Ctrl+D: discover | Ctrl+P: preset | Esc: cancel or quit | Ctrl+Q: quit",
    )
    .alignment(Alignment::Center)
    .block(Block::default().borders(Borders::ALL));
    frame.render_widget(footer, chunks[3]);

    if let Some(popup) = &app.popup {
        draw_popup(frame, app, *popup);
    }

    if app.discovery_open {
        draw_discovery(frame, app);
    }
}

fn visible_range(len: usize, selected: usize, max_visible: usize) -> (usize, usize) {
    if len <= max_visible {
        return (0, len);
    }
    let start = selected.min(len - max_visible);
    (start, start + max_visible)
}

fn draw_discovery(frame: &mut ratatui::Frame, app: &App) {
    let area = centered_rect(72, 62, frame.area());
    frame.render_widget(ratatui::widgets::Clear, area);

    let mut lines: Vec<Line> = Vec::new();
    if app.discovery_rx.is_some() {
        lines.push(Line::from(
            "Searching passively (no device is contacted)...",
        ));
    } else if app.discovery_results.is_empty() {
        lines.push(Line::from("No eSCL scanners found yet."));
    } else {
        let (start, end) = visible_range(app.discovery_results.len(), app.discovery_selected, 12);
        for (offset, scanner) in app.discovery_results[start..end].iter().enumerate() {
            let index = start + offset;
            let marker = if index == app.discovery_selected {
                "> "
            } else {
                "  "
            };
            let text = format!("{marker}{} — {}", scanner.name, scanner.base_url());
            if index == app.discovery_selected {
                lines.push(Line::from(Span::styled(
                    text,
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )));
            } else {
                lines.push(Line::from(text));
            }
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(
        "Up/Down + Enter fills the device field (nothing connects yet). Esc closes.",
    ));

    let title = format!("Discovered eSCL scanners ({})", app.discovery_results.len());
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(&title, true))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

/// The caption shown under the page preview. Single source of truth for both
/// layout (row count) and drawing.
fn popup_caption(page: usize, total: usize, low_res: bool) -> String {
    let mut caption = format!(
        "Page {} of {total} | Left/Right: page | O: viewer",
        page + 1
    );
    if low_res {
        caption.push_str(" (low-res)");
    }
    caption
}

/// Number of rows `lines` occupy when rendered as a `Paragraph` with
/// `Wrap { trim: true }` at `width` columns: 0 when `width` is 0, otherwise
/// at least 1.
///
/// ratatui 0.29 only exposes `Paragraph::line_count` behind an unstable
/// feature, so the paragraph is rendered into a scratch buffer with the same
/// wrapping code and the last non-blank row is found.
fn wrapped_rows(lines: &[&str], width: u16) -> usize {
    if width == 0 {
        return 0;
    }
    // Each wrapped row holds at least one character, so this bounds the rows.
    let max_rows: usize = lines.iter().map(|line| line.chars().count() + 1).sum();
    let height = u16::try_from(max_rows).unwrap_or(u16::MAX).max(1);
    let area = Rect::new(0, 0, width, height);
    let mut buffer = Buffer::empty(area);
    let text: Vec<Line> = lines.iter().map(|line| Line::from(*line)).collect();
    Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .render(area, &mut buffer);
    let used = (0..height)
        .rev()
        .find(|&y| (0..width).any(|x| buffer[(x, y)].symbol() != " "))
        .map_or(0, |y| usize::from(y) + 1);
    used.max(1)
}

/// Second placeholder line, shown when the page cannot be drawn inline.
const PLACEHOLDER_HINT: &str = "Press O to open the page in your system viewer.";

/// Page aspect assumed before any page has been decoded (A4 portrait).
const DEFAULT_PAGE_ASPECT: (u32, u32) = (210, 297);

/// Areas of the completion popup: options on the left, a vertical separator,
/// and the page preview on the right with a caption line under it.
struct PopupLayout {
    outer: Rect,
    options: Rect,
    /// Right pane, drawn with the separator line on its left edge.
    right: Rect,
    /// Space available for the page inside the right pane.
    avail: Rect,
    /// Aspect-correct page rectangle inside `avail`.
    image: Rect,
    caption: Rect,
}

/// Splits the completion popup into its panes. Shared by drawing and by
/// protocol preparation so both use the same image rectangle. `caption` is
/// the exact caption text; its wrapped height is reserved under the image.
fn popup_layout(
    frame_area: Rect,
    aspect: Option<(u32, u32)>,
    font_size: (u16, u16),
    caption: &str,
) -> PopupLayout {
    let outer = centered_rect(62, 86, frame_area);
    let inner = Block::default().borders(Borders::ALL).inner(outer);
    let options_width = (inner.width / 3)
        .clamp(24, 36)
        .min(inner.width.saturating_sub(12));
    let options = Rect {
        width: options_width,
        ..inner
    };
    let right = Rect {
        x: inner.x.saturating_add(options_width),
        width: inner.width.saturating_sub(options_width),
        ..inner
    };
    let right_inner = Block::default().borders(Borders::LEFT).inner(right);
    // Reserve exactly the rows the wrapped caption needs at this width.
    let caption_rows = wrapped_rows(&[caption], right_inner.width);
    let caption_height = u16::try_from(caption_rows)
        .unwrap_or(u16::MAX)
        .min(right_inner.height);
    let avail = Rect {
        height: right_inner.height.saturating_sub(caption_height),
        ..right_inner
    };
    let caption = Rect {
        y: right_inner.y.saturating_add(avail.height),
        height: caption_height,
        ..right_inner
    };
    let image = fit_aspect(avail, aspect.unwrap_or(DEFAULT_PAGE_ASPECT), font_size);
    PopupLayout {
        outer,
        options,
        right,
        avail,
        image,
        caption,
    }
}

/// Largest rectangle with the page's pixel aspect that fits inside `avail`,
/// centered horizontally and anchored at the top.
fn fit_aspect(avail: Rect, aspect: (u32, u32), font_size: (u16, u16)) -> Rect {
    let (page_w, page_h) = (u64::from(aspect.0), u64::from(aspect.1));
    if avail.width == 0 || avail.height == 0 || page_w == 0 || page_h == 0 {
        return Rect {
            width: 0,
            height: 0,
            ..avail
        };
    }
    let font_w = u64::from(font_size.0.max(1));
    let font_h = u64::from(font_size.1.max(1));
    let avail_w = u64::from(avail.width) * font_w;
    let avail_h = u64::from(avail.height) * font_h;
    let (pixels_w, pixels_h) = if avail_w * page_h <= avail_h * page_w {
        (avail_w, avail_w * page_h / page_w)
    } else {
        (avail_h * page_w / page_h, avail_h)
    };
    let cells_w = (pixels_w.div_ceil(font_w).max(1) as u16).min(avail.width);
    let cells_h = (pixels_h.div_ceil(font_h).max(1) as u16).min(avail.height);
    Rect {
        x: avail.x + (avail.width - cells_w) / 2,
        y: avail.y,
        width: cells_w,
        height: cells_h,
    }
}

fn draw_popup(frame: &mut ratatui::Frame, app: &App, popup: Popup) {
    let aspect = app.preview.as_ref().and_then(|preview| preview.aspect);
    let caption = app.preview_caption();
    let layout = popup_layout(frame.area(), aspect, app.preview_font_size(), &caption);
    frame.render_widget(ratatui::widgets::Clear, layout.outer);

    let in_scan = app.top_batch_len();
    let earlier = app.held_page_count() - in_scan;
    let mut lines = vec![Line::from(format!("{in_scan} page(s) in this scan."))];
    if app.batches.len() > 1 {
        lines.push(Line::from(format!(
            "Earlier scans held: {earlier} page(s)."
        )));
    }
    for (index, option) in POPUP_OPTIONS.iter().enumerate() {
        let marker = if index == popup.selected { "> " } else { "  " };
        let text = format!("{marker}{option}");
        if index == popup.selected {
            lines.push(Line::from(Span::styled(
                text,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
        } else {
            lines.push(Line::from(text));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(
        "Up/Down + Enter to choose. Esc discards this scan.",
    ));

    let title = format!("Scan finished - {in_scan} page(s)");
    frame.render_widget(panel(&title, true), layout.outer);
    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: true }),
        layout.options,
    );

    if let Some(preview) = &app.preview {
        draw_popup_preview(frame, preview, &layout, caption);
    }
}

/// Draws the attached page preview in the right pane of the popup.
fn draw_popup_preview(
    frame: &mut ratatui::Frame,
    preview: &PreviewState,
    layout: &PopupLayout,
    caption: String,
) {
    frame.render_widget(
        Block::default()
            .borders(Borders::LEFT)
            .border_style(Style::default().fg(Color::Yellow)),
        layout.right,
    );

    if let Some(protocol) = &preview.protocol {
        frame.render_widget(Image::new(protocol), layout.image);
    } else {
        let image_area = layout.avail;
        let reason = if preview.error.is_some() {
            "Could not decode this page for inline preview."
        } else {
            "No inline image preview in this terminal."
        };
        let texts = [reason, PLACEHOLDER_HINT];
        let needed = wrapped_rows(&texts, image_area.width);
        let height = u16::try_from(needed)
            .unwrap_or(u16::MAX)
            .min(image_area.height);
        let lines: Vec<Line> = texts.into_iter().map(Line::from).collect();
        let text_area = Rect {
            y: image_area.y + (image_area.height - height) / 2,
            height,
            ..image_area
        };
        frame.render_widget(
            Paragraph::new(lines)
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true }),
            text_area,
        );
    }

    frame.render_widget(
        Paragraph::new(caption)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true }),
        layout.caption,
    );
}

fn capabilities_lines(app: &App) -> Vec<Line<'static>> {
    let Some(capabilities) = &app.capabilities else {
        return vec![Line::from(
            "Not connected. Enter a scanner URL and press Enter.",
        )];
    };

    let mut lines = vec![
        Line::from(format!("Device: {}", capabilities.make_and_model)),
        Line::from(format!("Manufacturer: {}", capabilities.manufacturer)),
        Line::from(format!("eSCL version: {}", capabilities.version)),
        Line::from(""),
        Line::from("Sources:"),
    ];
    for source in &capabilities.sources {
        lines.push(Line::from(format!(
            "  {}: max {}x{} (1/300 in)",
            source_label(source.source),
            source.max_width,
            source.max_height
        )));
        lines.push(Line::from(format!(
            "    resolutions: {}",
            source
                .resolutions
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )));
        lines.push(Line::from(format!(
            "    formats: {}",
            source.formats.join(", ")
        )));
        lines.push(Line::from(format!(
            "    colors: {}",
            source
                .color_modes
                .iter()
                .map(|mode| color_label(*mode))
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn focus_cycles_through_all_fields() {
        let mut focus = Focus::Device;
        for _ in 0..6 {
            focus = focus.next();
        }
        assert_eq!(focus, Focus::Device);
        assert_eq!(Focus::Device.prev(), Focus::Out);
        assert_eq!(Focus::Out.next(), Focus::Device);
    }

    #[test]
    fn typing_edits_the_focused_text_field() {
        let mut app = App::new("http://192.0.2.50".to_owned());
        assert!(app.handle_key(key(KeyCode::Char('x'))).is_none());
        assert!(app.device_input.ends_with('x'));

        app.focus = Focus::Dpi;
        app.handle_key(key(KeyCode::Backspace));
        assert_eq!(app.dpi_input, "20");
        app.handle_key(key(KeyCode::Char('0')));
        assert_eq!(app.dpi_input, "200");
    }

    #[test]
    fn altgr_characters_are_text_input() {
        let mut event = key(KeyCode::Char('/'));
        event.modifiers = KeyModifiers::CONTROL | KeyModifiers::ALT;

        let mut app = App::new("http:".to_owned());
        assert!(app.handle_key(event).is_none());
        assert_eq!(app.device_input, "http:/");

        let mut accented = key(KeyCode::Char('ç'));
        accented.modifiers = KeyModifiers::CONTROL | KeyModifiers::ALT;
        app.handle_key(accented);
        assert_eq!(app.device_input, "http:/ç");

        let shortcut = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(app.handle_key(shortcut), Some(Action::StartScan));
    }

    #[test]
    fn arrows_cycle_enum_values() {
        let mut app = App::new(String::new());
        app.focus = Focus::Source;
        assert_eq!(SOURCE_CHOICES[app.source_idx], SourceChoice::Auto);
        app.handle_key(key(KeyCode::Right));
        assert_eq!(SOURCE_CHOICES[app.source_idx], SourceChoice::Platen);
        app.handle_key(key(KeyCode::Right));
        app.handle_key(key(KeyCode::Right));
        app.handle_key(key(KeyCode::Right));
        assert_eq!(SOURCE_CHOICES[app.source_idx], SourceChoice::Auto);
        app.handle_key(key(KeyCode::Left));
        assert_eq!(SOURCE_CHOICES[app.source_idx], SourceChoice::AdfDuplex);
    }

    #[test]
    fn auto_source_uses_adf_only_when_paper_is_loaded() {
        assert_eq!(
            resolve_source(SourceChoice::Auto, Some(AdfState::Loaded)),
            ScanSource::AdfSimplex
        );
        assert_eq!(
            resolve_source(SourceChoice::Auto, Some(AdfState::Empty)),
            ScanSource::Platen
        );
        assert_eq!(resolve_source(SourceChoice::Auto, None), ScanSource::Platen);
        // Explicit choices ignore the ADF state.
        assert_eq!(
            resolve_source(SourceChoice::Adf, Some(AdfState::Empty)),
            ScanSource::AdfSimplex
        );
        assert_eq!(
            resolve_source(SourceChoice::Platen, Some(AdfState::Loaded)),
            ScanSource::Platen
        );
    }

    #[test]
    fn ctrl_d_opens_discovery_and_selection_fills_the_device_field() {
        let mut app = App::new(String::new());
        let shortcut = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        assert_eq!(app.handle_key(shortcut), Some(Action::Discover));

        app.discovery_open = true;
        app.discovery_results = vec![DiscoveredScanner {
            name: "Brother DCP-T820DW".to_owned(),
            hostname: "BRW1234.local".to_owned(),
            addresses: vec!["192.0.2.50".parse().expect("ip")],
            port: 80,
            secure: false,
        }];
        assert!(app.handle_key(key(KeyCode::Down)).is_none());
        assert!(app.apply_discovery_selection());
        assert_eq!(app.device_input, "http://192.0.2.50:80");

        assert!(app.handle_key(key(KeyCode::Esc)).is_none());
        assert!(!app.discovery_open);
    }

    #[test]
    fn visible_range_keeps_the_selection_in_view() {
        assert_eq!(visible_range(3, 1, 12), (0, 3));
        assert_eq!(visible_range(30, 0, 12), (0, 12));
        assert_eq!(visible_range(30, 29, 12), (18, 30));
        assert_eq!(visible_range(30, 15, 12), (15, 27));
    }

    #[test]
    fn ctrl_p_cycles_presets_into_the_form() {
        let mut app = App::new(String::new());
        app.presets = vec![
            config::PresetConfig {
                name: "office".to_owned(),
                device_url: Some("http://192.0.2.50".to_owned()),
                source: Some("adf".to_owned()),
                dpi: Some(300),
                color: Some("grayscale".to_owned()),
                page_size: Some("letter".to_owned()),
                format: Some("pdf".to_owned()),
                output_dir: Some("scans".to_owned()),
            },
            config::PresetConfig {
                name: "quick".to_owned(),
                dpi: Some(100),
                ..Default::default()
            },
        ];

        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL)),
            Some(Action::CyclePreset)
        );
        app.apply_next_preset();
        assert_eq!(app.device_input, "http://192.0.2.50");
        assert_eq!(SOURCE_CHOICES[app.source_idx], SourceChoice::Adf);
        assert_eq!(app.dpi_input, "300");
        assert_eq!(COLOR_MODES[app.color_idx], ColorMode::Grayscale);
        assert_eq!(PAGE_SIZES[app.page_size_idx], "letter");
        assert_eq!(app.out_input, "scans");

        app.apply_next_preset();
        assert_eq!(app.dpi_input, "100");
        assert!(app.log.iter().any(|line| line.contains("quick")));
    }

    #[test]
    fn scan_requires_a_connection() {
        let mut app = App::new("http://192.0.2.50".to_owned());
        assert!(app.build_scan_job().is_none());
        assert!(app.log.iter().any(|line| line.contains("Connect")));
    }

    #[test]
    fn escape_quits_when_idle_and_cancels_when_busy() {
        let mut app = App::new(String::new());
        assert_eq!(app.handle_key(key(KeyCode::Esc)), Some(Action::Quit));

        let (_tx, rx) = mpsc::unbounded_channel::<ScanEvent>();
        app.scan_rx = Some(rx);
        assert_eq!(app.handle_key(key(KeyCode::Esc)), Some(Action::CancelScan));
    }

    #[test]
    fn drain_scan_events_applies_progress_and_completion() {
        let (tx, rx) = mpsc::unbounded_channel::<ScanEvent>();
        let mut app = App::new(String::new());
        app.scan_rx = Some(rx);

        tx.send(ScanEvent::Log("page one".to_owned()))
            .expect("send log");
        tx.send(ScanEvent::PageBuffered {
            path: PathBuf::from("page-1.jpg"),
        })
        .expect("send page");
        tx.send(ScanEvent::Done { pages: 1 }).expect("send done");
        drain_scan_events(&mut app);

        assert!(!app.busy());
        assert!(app.log.iter().any(|line| line.contains("page one")));
        assert!(app.log.iter().any(|line| line.contains("Batch finished")));
        assert_eq!(app.batches.len(), 1);
        assert_eq!(app.batches[0].pages.len(), 1);
        assert!(app.current_batch.is_none());
        assert!(app.popup.is_some());
        assert_eq!(app.preview.as_ref().expect("attached preview").page, 0);
    }

    #[test]
    fn empty_scan_reopens_the_popup_for_earlier_scans() {
        let mut app = App::new(String::new());
        app.batches = vec![batch("earlier", 2)];

        let (tx, rx) = mpsc::unbounded_channel::<ScanEvent>();
        app.scan_rx = Some(rx);
        app.current_batch = Some(PageBatch::default());
        tx.send(ScanEvent::Done { pages: 0 }).expect("send done");
        drain_scan_events(&mut app);

        assert_eq!(app.batches.len(), 1);
        assert!(app.popup.is_some());
        assert!(app.preview.is_some());
        assert_eq!(
            app.preview_page_path(),
            Some(app.batches[0].pages[0].clone())
        );

        let mut fresh = App::new(String::new());
        let (tx, rx) = mpsc::unbounded_channel::<ScanEvent>();
        fresh.scan_rx = Some(rx);
        tx.send(ScanEvent::Cancelled).expect("send cancelled");
        drain_scan_events(&mut fresh);
        assert!(fresh.batches.is_empty());
        assert!(fresh.popup.is_none());
        assert!(fresh.preview.is_none());
    }

    #[test]
    fn popup_selection_cycles_and_enter_chooses() {
        let mut app = App::new(String::new());
        app.popup = Some(Popup { selected: 0 });

        assert!(app.handle_key(key(KeyCode::Down)).is_none());
        assert_eq!(app.popup.expect("popup").selected, 1);
        assert_eq!(app.handle_key(key(KeyCode::Enter)), Some(Action::SaveAsPdf));
        assert!(app.handle_key(key(KeyCode::Down)).is_none());
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(Action::ScanAnotherPage)
        );
        assert!(app.handle_key(key(KeyCode::Down)).is_none());
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(Action::DiscardCurrentScan)
        );
        assert!(app.handle_key(key(KeyCode::Down)).is_none());
        assert_eq!(app.popup.expect("popup").selected, 0, "wraps to the top");
        assert_eq!(
            app.handle_key(key(KeyCode::Esc)),
            Some(Action::DiscardCurrentScan)
        );
    }

    /// A batch of `count` pages under a temp folder that does not exist.
    fn batch(name: &str, count: usize) -> PageBatch {
        let dir = std::env::temp_dir().join(format!(
            "stepbrother-tui-missing-{name}-{}",
            std::process::id()
        ));
        let pages = (1..=count)
            .map(|n| dir.join(format!("page-{n}.jpg")))
            .collect();
        PageBatch { dir, pages }
    }

    #[test]
    fn discard_current_scan_drops_only_the_top_batch() {
        let session = test_dir("discard");
        let real_batch = |name: &str, count: usize| {
            let dir = session.join(name);
            std::fs::create_dir_all(&dir).expect("batch dir");
            let pages: Vec<PathBuf> = (1..=count)
                .map(|n| {
                    let page = dir.join(format!("page-{n}.jpg"));
                    std::fs::write(&page, test_jpeg()).expect("page");
                    page
                })
                .collect();
            PageBatch { dir, pages }
        };
        let first = real_batch("batch-1", 3);
        let second = real_batch("batch-2", 2);
        let (first_dir, first_page) = (first.dir.clone(), first.pages[0].clone());
        let second_dir = second.dir.clone();

        let mut app = App::new(String::new());
        app.session_temp = Some(session.clone());
        app.batches = vec![first, second];
        app.show_top_batch_popup();
        app.popup = Some(Popup { selected: 3 });
        app.handle_key(key(KeyCode::Right));
        assert_eq!(app.preview.as_ref().expect("preview").page, 1);

        app.discard_current_scan();
        assert!(!second_dir.exists(), "top batch folder removed");
        assert!(
            first_dir.exists() && first_page.exists(),
            "earlier batch kept"
        );
        assert!(session.exists());
        assert_eq!(app.batches.len(), 1);
        assert_eq!(app.top_batch_len(), 3);
        assert_eq!(app.popup.expect("popup").selected, 0);
        assert_eq!(app.preview.as_ref().expect("preview reset").page, 0);
        assert_eq!(app.preview_page_path(), Some(first_page));

        app.discard_current_scan();
        assert!(!session.exists(), "session temp removed");
        assert!(app.batches.is_empty());
        assert!(app.popup.is_none());
        assert!(app.preview.is_none());
        assert!(app.session_temp.is_none());
    }

    #[test]
    fn popup_preview_navigation_clamps_and_keeps_the_popup() {
        let mut app = App::new(String::new());
        app.batches = vec![batch("earlier", 1), batch("preview", 3)];
        app.show_top_batch_popup();
        app.popup = Some(Popup { selected: 2 });
        assert_eq!(app.preview.as_ref().expect("preview").page, 0);
        assert_eq!(
            app.preview_page_path(),
            Some(app.batches[1].pages[0].clone())
        );

        app.handle_key(key(KeyCode::Left));
        assert_eq!(app.preview.as_ref().expect("preview").page, 0);
        for _ in 0..5 {
            app.handle_key(key(KeyCode::Right));
        }
        assert_eq!(app.preview.as_ref().expect("preview").page, 2);
        app.handle_key(key(KeyCode::Left));
        assert_eq!(app.preview.as_ref().expect("preview").page, 1);

        assert_eq!(
            app.handle_key(key(KeyCode::Char('o'))),
            Some(Action::OpenInViewer)
        );
        assert_eq!(
            app.handle_key(key(KeyCode::Char('O'))),
            Some(Action::OpenInViewer)
        );
        assert_eq!(app.preview.as_ref().expect("preview").page, 1);
        assert_eq!(app.popup.expect("popup").selected, 2);
        assert_eq!(app.batches.len(), 2);
        assert_eq!(app.held_page_count(), 4);
    }

    #[test]
    fn closing_the_popup_drops_the_attached_preview() {
        let mut app = App::new(String::new());
        app.batches = vec![batch("another", 2)];
        app.show_top_batch_popup();
        app.scan_another_page();
        assert!(app.popup.is_none());
        assert!(app.preview.is_none());
        assert_eq!(app.batches.len(), 1);

        app.show_top_batch_popup();
        app.clear_all_pages();
        assert!(app.popup.is_none());
        assert!(app.preview.is_none());
    }

    #[test]
    fn protocol_types_map_to_preview_modes() {
        assert_eq!(preview_mode_for(ProtocolType::Sixel), PreviewMode::High);
        assert_eq!(preview_mode_for(ProtocolType::Kitty), PreviewMode::High);
        assert_eq!(preview_mode_for(ProtocolType::Iterm2), PreviewMode::High);
        assert_eq!(preview_mode_for(ProtocolType::Halfblocks), PreviewMode::Low);
        assert_eq!(preview_mode_from_picker(None), PreviewMode::Placeholder);
    }

    #[test]
    fn viewer_command_matches_the_host_system() {
        let path = Path::new("page-1.jpg");
        let (program, args) = viewer_command(path).expect("supported system");
        if cfg!(target_os = "windows") {
            assert_eq!(program, "cmd");
            assert_eq!(
                args,
                ViewerArgs::Raw(OsString::from("/C start \"\" \"page-1.jpg\""))
            );
        } else if cfg!(target_os = "macos") {
            assert_eq!(program, "open");
            assert_eq!(args, ViewerArgs::Args(vec![OsString::from("page-1.jpg")]));
        } else {
            assert_eq!(program, "xdg-open");
            assert_eq!(args, ViewerArgs::Args(vec![OsString::from("page-1.jpg")]));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_start_arg_quotes_cmd_metacharacters() {
        let path = Path::new(r"C:\Users\R&D\page 1.jpg");
        assert_eq!(
            windows_start_arg(path),
            OsString::from(r#"/C start "" "C:\Users\R&D\page 1.jpg""#)
        );
    }

    fn halfblocks_picker() -> Picker {
        let mut picker = Picker::from_fontsize(FALLBACK_FONT_SIZE);
        picker.set_protocol_type(ProtocolType::Halfblocks);
        picker
    }

    #[test]
    fn prepare_preview_without_picker_or_file_uses_the_placeholder() {
        let frame_area = Rect::new(0, 0, 120, 40);
        let mut app = App::new(String::new());
        app.batches = vec![batch("prepare", 1)];
        app.show_top_batch_popup();

        assert!(app.prepare_preview(frame_area));
        let prepared_area =
            popup_layout(frame_area, None, FALLBACK_FONT_SIZE, &one_page_caption()).image;
        assert_eq!(
            app.preview.as_ref().expect("preview").prepared_for,
            Some((app.batches[0].pages[0].clone(), prepared_area))
        );
        let preview = app.preview.as_ref().expect("preview");
        assert!(preview.protocol.is_none());
        assert!(preview.error.is_none());
        assert!(!app.prepare_preview(frame_area), "cached preparation");

        app.picker = Some(halfblocks_picker());
        app.preview.as_mut().expect("preview").invalidate();
        assert!(app.prepare_preview(frame_area));
        let preview = app.preview.as_ref().expect("preview");
        assert!(preview.protocol.is_none());
        assert!(preview.error.is_some(), "missing file is a decode error");
        assert!(preview.aspect.is_none());
        assert!(
            !app.prepare_preview(frame_area),
            "stable after a decode error"
        );
    }

    const LAYOUT_FONT: (u16, u16) = (10, 20);

    /// Caption for page 1 of a one-page scan, without the low-res suffix.
    fn one_page_caption() -> String {
        popup_caption(0, 1, false)
    }

    #[test]
    fn wrapped_rows_matches_ratatui_wrapping() {
        let caption = "Page 1 of 1 | Left/Right: page | O: viewer";
        assert_eq!(one_page_caption(), caption);
        assert_eq!(
            popup_caption(2, 5, true),
            "Page 3 of 5 | Left/Right: page | O: viewer (low-res)"
        );
        assert_eq!(
            wrapped_rows(&["Could not decode this page for inline preview."], 23),
            3
        );
        assert_eq!(wrapped_rows(&[PLACEHOLDER_HINT], 23), 3);
        assert_eq!(
            wrapped_rows(
                &[
                    "Could not decode this page for inline preview.",
                    PLACEHOLDER_HINT
                ],
                23
            ),
            6
        );
        assert_eq!(wrapped_rows(&[caption], 23), 3);
        assert_eq!(wrapped_rows(&[caption], 80), 1);
        assert_eq!(wrapped_rows(&[caption], 0), 0);
        assert_eq!(wrapped_rows(&[caption], 1), caption.replace(' ', "").len());
    }

    #[test]
    fn popup_layout_reserves_the_wrapped_caption_on_narrow_terminals() {
        let frame = Rect::new(0, 0, 80, 24);
        for low_res in [false, true] {
            let caption = popup_caption(0, 1, low_res);
            let layout = popup_layout(frame, None, LAYOUT_FONT, &caption);
            assert_eq!(layout.avail.width, 23, "right pane at 80x24");
            assert_eq!(layout.caption.height, 3, "low_res: {low_res}");
            assert_eq!(layout.caption.y, layout.avail.y + layout.avail.height);
            assert_eq!(layout.caption.x, layout.avail.x);
            assert_eq!(layout.caption.width, layout.avail.width);
            for area in [layout.avail, layout.image, layout.caption] {
                assert!(area.x >= frame.x && area.right() <= frame.right());
                assert!(area.y >= frame.y && area.bottom() <= frame.bottom());
            }
            assert!(layout.image.bottom() <= layout.caption.y);
        }
    }

    #[test]
    fn popup_layout_uses_one_caption_row_on_wide_terminals() {
        let frame = Rect::new(0, 0, 200, 60);
        for low_res in [false, true] {
            let layout = popup_layout(frame, None, LAYOUT_FONT, &popup_caption(0, 1, low_res));
            assert_eq!(layout.caption.height, 1, "low_res: {low_res}");
        }
    }

    #[test]
    fn dumb_terminals_are_not_queried() {
        assert!(is_dumb_term(Some(OsStr::new("dumb"))));
        assert!(is_dumb_term(Some(OsStr::new("DUMB"))));
        assert!(!is_dumb_term(Some(OsStr::new("xterm-256color"))));
        assert!(!is_dumb_term(Some(OsStr::new(""))));
        assert!(!is_dumb_term(None));
    }

    #[test]
    fn popup_layout_fits_portrait_pages_to_the_pane_height() {
        let frame = Rect::new(0, 0, 200, 60);
        let layout = popup_layout(frame, Some((2480, 3508)), LAYOUT_FONT, &one_page_caption());
        let (avail, image) = (layout.avail, layout.image);
        assert!(avail.width > 0 && avail.height > 0);
        assert_eq!(image.height, avail.height);
        assert!(image.width <= avail.width);
        assert_eq!(image.y, avail.y);
        let left_gap = image.x - avail.x;
        let right_gap = avail.right() - image.right();
        assert!(left_gap.abs_diff(right_gap) <= 1, "horizontally centered");
        assert!(layout.options.right() <= layout.right.x);
        assert_eq!(layout.caption.y, avail.bottom());
    }

    #[test]
    fn popup_layout_fits_landscape_pages_to_the_pane_width() {
        let frame = Rect::new(0, 0, 200, 60);
        let layout = popup_layout(frame, Some((3508, 2480)), LAYOUT_FONT, &one_page_caption());
        assert_eq!(layout.image.width, layout.avail.width);
        assert!(layout.image.height <= layout.avail.height);
        assert_eq!(layout.image.y, layout.avail.y);
    }

    #[test]
    fn popup_layout_survives_tiny_frames() {
        for (width, height) in [(20, 8), (1, 1), (0, 0), (3, 40), (80, 2)] {
            let frame = Rect::new(0, 0, width, height);
            for aspect in [None, Some((2480, 3508)), Some((0, 0))] {
                let layout = popup_layout(frame, aspect, LAYOUT_FONT, &one_page_caption());
                assert_eq!(layout.caption.y, layout.avail.bottom());
                for area in [
                    layout.outer,
                    layout.options,
                    layout.right,
                    layout.avail,
                    layout.image,
                    layout.caption,
                ] {
                    assert!(area.x >= frame.x && area.right() <= frame.right());
                    assert!(area.y >= frame.y && area.bottom() <= frame.bottom());
                }
            }
        }
    }

    #[test]
    fn prepare_preview_decodes_a_real_jpeg() {
        let dir = test_dir("preview");
        let page = dir.join("page-1.jpg");
        image::RgbImage::from_pixel(40, 60, image::Rgb([200, 30, 30]))
            .save(&page)
            .expect("encode jpeg");

        let mut app = App::new(String::new());
        app.picker = Some(halfblocks_picker());
        app.batches = vec![PageBatch {
            dir: dir.clone(),
            pages: vec![page],
        }];
        app.show_top_batch_popup();
        let frame = Rect::new(0, 0, 100, 30);
        assert!(app.prepare_preview(frame));
        let preview = app.preview.as_ref().expect("preview");
        assert!(preview.protocol.is_some());
        assert!(preview.error.is_none());
        assert_eq!(preview.aspect, Some((40, 60)));
        let expected = popup_layout(
            frame,
            Some((40, 60)),
            FALLBACK_FONT_SIZE,
            &one_page_caption(),
        )
        .image;
        assert_eq!(
            preview.prepared_for.as_ref().map(|(_, rect)| *rect),
            Some(expected)
        );
        // The protocol area carries only the encoded size, not the position.
        assert_eq!(
            preview
                .protocol
                .as_ref()
                .map(|protocol| (protocol.area().width, protocol.area().height)),
            Some((expected.width, expected.height)),
            "the image is scaled to fill its rectangle"
        );
        assert!(!app.prepare_preview(frame), "stable after decoding");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_preview_encodes_for_graphics_protocols() {
        let dir = test_dir("protocols");
        let page = dir.join("page-1.jpg");
        image::RgbImage::from_pixel(40, 60, image::Rgb([30, 30, 200]))
            .save(&page)
            .expect("encode jpeg");

        for protocol_type in [ProtocolType::Iterm2, ProtocolType::Sixel] {
            let mut picker = Picker::from_fontsize(FALLBACK_FONT_SIZE);
            picker.set_protocol_type(protocol_type);
            let mut app = App::new(String::new());
            app.picker = Some(picker);
            app.batches = vec![PageBatch {
                dir: PathBuf::new(),
                pages: vec![page.clone()],
            }];
            app.show_top_batch_popup();
            assert!(app.prepare_preview(Rect::new(0, 0, 100, 30)));
            let preview = app.preview.as_ref().expect("preview");
            assert_eq!(preview.error, None, "{protocol_type:?}");
            assert!(preview.protocol.is_some(), "{protocol_type:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_jpeg() -> Vec<u8> {
        test_jpeg_sized(100, 200)
    }

    /// Minimal JPEG header (SOI + SOF0) declaring the given size, enough for
    /// `jpeg_info`.
    fn test_jpeg_sized(width: u16, height: u16) -> Vec<u8> {
        let [h_hi, h_lo] = height.to_be_bytes();
        let [w_hi, w_lo] = width.to_be_bytes();
        vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x08, 8, h_hi, h_lo, w_hi, w_lo, 3,
        ]
    }

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "stepbrother-tui-finalize-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        dir
    }

    #[test]
    fn finalize_jpg_single_page_uses_numbered_name() {
        let dir = test_dir("jpg");
        let page = dir.join("page-1.jpg");
        std::fs::write(&page, test_jpeg()).expect("page");

        let mut app = App::new(String::new());
        app.out_input = dir.display().to_string();
        app.batches = vec![PageBatch {
            dir: PathBuf::new(),
            pages: vec![page],
        }];
        app.popup = Some(Popup { selected: 0 });
        app.finalize_jpg();

        let saved = dir.join("scan-1.jpg");
        assert_eq!(std::fs::read(&saved).expect("saved"), test_jpeg());
        assert!(app.batches.is_empty());
        assert!(app.popup.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finalize_pdf_muxes_pages_in_order() {
        let dir = test_dir("pdf");
        let first = dir.join("page-1.jpg");
        std::fs::write(&first, test_jpeg_sized(111, 222)).expect("page");
        let second = dir.join("page-2.jpg");
        std::fs::write(&second, test_jpeg_sized(333, 444)).expect("page");

        let mut app = App::new(String::new());
        app.out_input = dir.display().to_string();
        // Pages from two scans are muxed in capture order.
        app.batches = vec![
            PageBatch {
                dir: PathBuf::new(),
                pages: vec![first],
            },
            PageBatch {
                dir: PathBuf::new(),
                pages: vec![second],
            },
        ];
        app.popup = Some(Popup { selected: 1 });
        app.capture_dpi = 200;
        app.finalize_pdf();

        let saved = std::fs::read(dir.join("scan-1.pdf")).expect("pdf");
        let text = String::from_utf8_lossy(&saved);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/Count 2"));
        let first_at = text
            .find("/Width 111 /Height 222")
            .expect("first page image");
        let second_at = text
            .find("/Width 333 /Height 444")
            .expect("second page image");
        assert!(first_at < second_at, "earlier batch comes first");
        assert!(app.batches.is_empty());
        assert!(app.popup.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    const MOCK_CAPABILITIES_XML: &str = r#"<scan:ScannerCapabilities xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03" xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm">
  <pwg:Version>2.63</pwg:Version>
  <pwg:MakeAndModel>Mock Scanner</pwg:MakeAndModel>
  <scan:Platen>
    <scan:PlatenInputCaps>
      <scan:MaxWidth>2550</scan:MaxWidth>
      <scan:MaxHeight>3507</scan:MaxHeight>
      <scan:SettingProfiles>
        <scan:SettingProfile>
          <scan:ColorModes>
            <scan:ColorMode>RGB24</scan:ColorMode>
          </scan:ColorModes>
          <scan:DocumentFormats>
            <pwg:DocumentFormat>image/jpeg</pwg:DocumentFormat>
          </scan:DocumentFormats>
          <scan:SupportedResolutions>
            <scan:DiscreteResolutions>
              <scan:DiscreteResolution>
                <scan:XResolution>200</scan:XResolution>
              </scan:DiscreteResolution>
            </scan:DiscreteResolutions>
          </scan:SupportedResolutions>
        </scan:SettingProfile>
      </scan:SettingProfiles>
    </scan:PlatenInputCaps>
  </scan:Platen>
</scan:ScannerCapabilities>"#;

    #[tokio::test]
    async fn run_scan_saves_the_mocked_page() {
        use axum::{
            Router,
            body::Body,
            http::{StatusCode, header},
            response::IntoResponse,
            routing::{delete, get, post},
        };
        use std::sync::atomic::AtomicUsize;

        let next_calls = Arc::new(AtomicUsize::new(0));
        let next_state = Arc::clone(&next_calls);
        let app = Router::new()
            .route(
                "/eSCL/ScanJobs",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        [(header::LOCATION, "/eSCL/ScanJobs/job-1")],
                    )
                }),
            )
            .route(
                "/eSCL/ScanJobs/job-1/NextDocument",
                get(move || {
                    let next_state = Arc::clone(&next_state);
                    async move {
                        let call = next_state.fetch_add(1, Ordering::SeqCst);
                        if call == 0 {
                            (
                                [(header::CONTENT_TYPE, "image/jpeg")],
                                Body::from(vec![0xFF_u8, 0xD8, 0xFF, 0xD9]),
                            )
                                .into_response()
                        } else {
                            StatusCode::NOT_FOUND.into_response()
                        }
                    }
                }),
            )
            .route("/eSCL/ScanJobs/job-1", delete(|| async { StatusCode::OK }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let address = listener.local_addr().expect("mock address");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve mock");
        });

        let out = std::env::temp_dir().join(format!("stepbrother-tui-test-{}", std::process::id()));
        let client = EsclClient::new(&format!("http://{address}")).expect("client");
        let capabilities = Capabilities::parse(MOCK_CAPABILITIES_XML).expect("capabilities");
        let settings = ScanSettings {
            source: ScanSource::Platen,
            resolution_dpi: 200,
            color_mode: ColorMode::Color,
            page_size: "a4".to_owned(),
            output_format: "jpeg".to_owned(),
        };
        let job = ScanJob {
            client,
            capabilities,
            settings,
            source: ScanSource::Platen,
            temp_dir: out.clone(),
            page_offset: 1,
        };

        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(run_scan(job, Arc::new(AtomicBool::new(false)), tx));

        let mut done = false;
        let mut buffered_path = None;
        while let Ok(Some(event)) = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
            match event {
                ScanEvent::PageBuffered { path } => buffered_path = Some(path),
                ScanEvent::Done { pages } => {
                    assert_eq!(pages, 1);
                    done = true;
                    break;
                }
                ScanEvent::Failed(message) => panic!("scan failed: {message}"),
                ScanEvent::Cancelled => panic!("scan was cancelled"),
                _ => {}
            }
        }
        assert!(done, "scan did not complete");

        let saved = tokio::fs::read(buffered_path.expect("buffered page"))
            .await
            .expect("saved page");
        assert_eq!(saved, vec![0xFF, 0xD8, 0xFF, 0xD9]);
        let _ = tokio::fs::remove_dir_all(&out).await;
    }
}
