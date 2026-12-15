use std::io;
use std::path::{Path, PathBuf};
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
    layout::{Alignment, Constraint, Direction, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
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
    "Discard pages",
];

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
    DiscardPages,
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
    buffered_pages: Vec<PathBuf>,
    session_temp: Option<PathBuf>,
    capture_dpi: u32,
    popup: Option<Popup>,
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
            buffered_pages: Vec::new(),
            session_temp: None,
            capture_dpi: 200,
            popup: None,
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
            KeyCode::Esc => Some(Action::DiscardPages),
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
                _ => Action::DiscardPages,
            }),
            _ => None,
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

        let temp_dir = match &self.session_temp {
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
        job.temp_dir = temp_dir;
        job.page_offset = self.buffered_pages.len() as u32 + 1;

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

    fn discard_buffered_pages(&mut self) {
        if let Some(dir) = self.session_temp.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
        self.buffered_pages.clear();
        self.popup = None;
    }

    fn scan_another_page(&mut self) {
        self.popup = None;
        self.log(format!(
            "Keeping {} page(s); scanning another page.",
            self.buffered_pages.len()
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

        let destination = if self.buffered_pages.len() == 1 {
            let only = &self.buffered_pages[0];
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
            for (index, page) in self.buffered_pages.iter().enumerate() {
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
            self.buffered_pages.len(),
            destination.display()
        ));
        self.discard_buffered_pages();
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
        let write_result = (|| -> Result<()> {
            if self.buffered_pages.len() == 1 {
                let bytes = std::fs::read(&self.buffered_pages[0])?;
                if bytes.starts_with(b"%PDF") {
                    std::fs::write(&dest, bytes)?;
                    return Ok(());
                }
            }
            let mut pages = Vec::with_capacity(self.buffered_pages.len());
            let mut buffers = Vec::with_capacity(self.buffered_pages.len());
            for path in &self.buffered_pages {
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
                    self.buffered_pages.len(),
                    dest.display()
                ));
                self.discard_buffered_pages();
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
        terminal.draw(|frame| draw(frame, app))?;
        poll_discovery(app);
        drain_scan_events(app);

        let mut action = None;
        if event::poll(Duration::from_millis(100))? {
            if let Event::Key(key) = event::read()? {
                action = app.handle_key(key);
            }
        }

        match action {
            Some(Action::Quit) => {
                if app.busy() {
                    app.request_cancel();
                    continue;
                }
                app.discard_buffered_pages();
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
            Some(Action::DiscardPages) => {
                app.discard_buffered_pages();
                app.log("Pages discarded.");
            }
            Some(Action::Discover) => {
                app.discovery_open = true;
                app.start_discovery();
            }
            Some(Action::CyclePreset) => app.apply_next_preset(),
            None => {}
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
                app.buffered_pages.push(path);
                app.log(format!(
                    "Captured page {} ({} buffered).",
                    app.buffered_pages.len(),
                    app.buffered_pages.len()
                ));
            }
            Ok(ScanEvent::Done { pages }) => {
                app.log(format!("Batch finished: {pages} new page(s)."));
                if app.buffered_pages.is_empty() {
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
        if !app.buffered_pages.is_empty() {
            app.popup = Some(Popup { selected: 0 });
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

fn draw_popup(frame: &mut ratatui::Frame, app: &App, popup: Popup) {
    let area = centered_rect(56, 42, frame.area());
    frame.render_widget(ratatui::widgets::Clear, area);

    let mut lines = vec![Line::from(format!(
        "{} page(s) captured.",
        app.buffered_pages.len()
    ))];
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
    lines.push(Line::from("Up/Down + Enter to choose. Esc discards."));

    let title = format!("Scan finished - {} page(s)", app.buffered_pages.len());
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(&title, true))
            .wrap(Wrap { trim: true }),
        area,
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
        assert_eq!(app.buffered_pages.len(), 1);
        assert!(app.popup.is_some());
    }

    #[test]
    fn popup_selection_cycles_and_enter_chooses() {
        let mut app = App::new(String::new());
        app.popup = Some(Popup { selected: 0 });

        assert!(app.handle_key(key(KeyCode::Down)).is_none());
        assert_eq!(app.popup.expect("popup").selected, 1);
        assert_eq!(app.handle_key(key(KeyCode::Enter)), Some(Action::SaveAsPdf));
        assert_eq!(
            app.handle_key(key(KeyCode::Esc)),
            Some(Action::DiscardPages)
        );
    }

    fn test_jpeg() -> Vec<u8> {
        vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x08, 8, 0x00, 0xC8, 0x00, 0x64, 3,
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
        app.buffered_pages = vec![page];
        app.popup = Some(Popup { selected: 0 });
        app.finalize_jpg();

        let saved = dir.join("scan-1.jpg");
        assert_eq!(std::fs::read(&saved).expect("saved"), test_jpeg());
        assert!(app.buffered_pages.is_empty());
        assert!(app.popup.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finalize_pdf_muxes_pages_in_order() {
        let dir = test_dir("pdf");
        let mut pages = Vec::new();
        for n in 1..=2 {
            let page = dir.join(format!("page-{n}.jpg"));
            std::fs::write(&page, test_jpeg()).expect("page");
            pages.push(page);
        }

        let mut app = App::new(String::new());
        app.out_input = dir.display().to_string();
        app.buffered_pages = pages;
        app.popup = Some(Popup { selected: 1 });
        app.capture_dpi = 200;
        app.finalize_pdf();

        let saved = std::fs::read(dir.join("scan-1.pdf")).expect("pdf");
        let text = String::from_utf8_lossy(&saved);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/Count 2"));
        assert!(app.buffered_pages.is_empty());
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
