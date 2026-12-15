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
    layout::{Alignment, Constraint, Direction, Layout, Position},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
};
use stepbrother_core::{ColorMode, ScanSettings, ScanSource};
use stepbrother_escl::{Capabilities, EsclClient};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use crate::{FormatArg, config, content_type_extension, output_path};

const SOURCES: [ScanSource; 3] = [
    ScanSource::Platen,
    ScanSource::AdfSimplex,
    ScanSource::AdfDuplex,
];
const FORMATS: [FormatArg; 2] = [FormatArg::Jpeg, FormatArg::Pdf];
const COLOR_MODES: [ColorMode; 3] = [
    ColorMode::Color,
    ColorMode::Grayscale,
    ColorMode::BlackAndWhite,
];
const PAGE_SIZES: [&str; 4] = ["a4", "a5", "letter", "legal"];
const LOG_LINES: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Device,
    Source,
    Dpi,
    Format,
    Color,
    PageSize,
    Out,
}

impl Focus {
    fn next(self) -> Self {
        match self {
            Self::Device => Self::Source,
            Self::Source => Self::Dpi,
            Self::Dpi => Self::Format,
            Self::Format => Self::Color,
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
            Self::Format => Self::Dpi,
            Self::Color => Self::Format,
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
}

#[derive(Debug)]
enum ScanEvent {
    Log(String),
    PageSaved { path: PathBuf, bytes: u64 },
    Done { pages: u32 },
    Cancelled,
    Failed(String),
}

struct ScanJob {
    client: EsclClient,
    capabilities: Capabilities,
    settings: ScanSettings,
    source: ScanSource,
    format: FormatArg,
    out: PathBuf,
}

struct App {
    device_input: String,
    client: Option<EsclClient>,
    capabilities: Option<Capabilities>,
    device_state: String,
    focus: Focus,
    source_idx: usize,
    format_idx: usize,
    color_idx: usize,
    page_size_idx: usize,
    dpi_input: String,
    out_input: String,
    log: Vec<String>,
    scan_rx: Option<mpsc::UnboundedReceiver<ScanEvent>>,
    cancel_flag: Option<Arc<AtomicBool>>,
}

impl App {
    fn new(initial_device: String) -> Self {
        Self {
            device_input: initial_device,
            client: None,
            capabilities: None,
            device_state: "not connected".to_owned(),
            focus: Focus::Device,
            source_idx: 0,
            format_idx: 0,
            color_idx: 0,
            page_size_idx: 0,
            dpi_input: "200".to_owned(),
            out_input: "scan.jpg".to_owned(),
            log: vec!["StepBrother TUI. Type a scanner URL and press Enter to connect.".to_owned()],
            scan_rx: None,
            cancel_flag: None,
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

    fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        if key.kind == KeyEventKind::Release {
            return None;
        }

        // AltGr sends CONTROL|ALT together on Windows Latin layouts.
        // Treat that combination as text input, not as a shortcut.
        let altgr = key.modifiers.contains(KeyModifiers::CONTROL)
            && key.modifiers.contains(KeyModifiers::ALT);
        if key.modifiers.contains(KeyModifiers::CONTROL) && !altgr {
            return match key.code {
                KeyCode::Char('s') | KeyCode::Char('S') => Some(Action::StartScan),
                KeyCode::Char('r') | KeyCode::Char('R') => Some(Action::RefreshStatus),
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
            Focus::Source => cycle(&mut self.source_idx, SOURCES.len(), forward),
            Focus::Format => cycle(&mut self.format_idx, FORMATS.len(), forward),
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

        let out = self.out_input.trim();
        if out.is_empty() {
            self.log("Output path must not be empty.");
            return None;
        }

        let source = SOURCES[self.source_idx];
        let format = FORMATS[self.format_idx];
        let settings = ScanSettings {
            source,
            resolution_dpi: dpi,
            color_mode: COLOR_MODES[self.color_idx],
            page_size: PAGE_SIZES[self.page_size_idx].to_owned(),
            output_format: format.as_str().to_owned(),
        };

        Some(ScanJob {
            client,
            capabilities,
            settings,
            source,
            format,
            out: PathBuf::from(out),
        })
    }

    fn start_scan(&mut self) {
        if self.busy() {
            self.log("A scan is already running.");
            return;
        }
        let Some(job) = self.build_scan_job() else {
            return;
        };

        let (tx, rx) = mpsc::unbounded_channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.log(format!(
            "Starting scan: {} at {} dpi ({}).",
            source_label(job.source),
            job.settings.resolution_dpi,
            job.format.as_str()
        ));
        self.scan_rx = Some(rx);
        self.cancel_flag = Some(Arc::clone(&cancel));
        tokio::spawn(run_scan(job, cancel, tx));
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
        .or(saved.device_url)
        .unwrap_or_default();
    let mut app = App::new(initial);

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
                break;
            }
            Some(Action::Connect) => connect(app).await,
            Some(Action::RefreshStatus) => refresh_status(app).await,
            Some(Action::StartScan) => app.start_scan(),
            Some(Action::CancelScan) => app.request_cancel(),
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
            let saved = config::Config {
                device_url: Some(client.base_url().to_string()),
            };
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

fn drain_scan_events(app: &mut App) {
    let Some(mut rx) = app.scan_rx.take() else {
        return;
    };
    let mut finished = false;
    loop {
        match rx.try_recv() {
            Ok(ScanEvent::Log(message)) => app.log(message),
            Ok(ScanEvent::PageSaved { path, bytes }) => {
                app.log(format!("Saved {} ({bytes} bytes)", path.display()));
            }
            Ok(ScanEvent::Done { pages }) => {
                app.log(format!("Scan complete: {pages} page(s)."));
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
    }
}

async fn run_scan(job: ScanJob, cancel: Arc<AtomicBool>, events: mpsc::UnboundedSender<ScanEvent>) {
    let ScanJob {
        client,
        capabilities,
        settings,
        source,
        format,
        out,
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
                        if extension != format.extension() {
                            let _ = events.send(ScanEvent::Log(format!(
                                "Warning: scanner returned {} instead of {}; saving with .{extension} extension",
                                document.content_type,
                                format.as_str()
                            )));
                        }
                        extension
                    }
                    None => format.extension(),
                };
                let path = output_path(&out, page, source, extension);
                match save_page(&mut document, &path, source, page, &cancel).await {
                    Ok(bytes) => {
                        let _ = events.send(ScanEvent::PageSaved { path, bytes });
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

    if page == 1 {
        let _ = events.send(ScanEvent::Failed(
            "the scanner returned no pages".to_owned(),
        ));
    } else {
        let _ = events.send(ScanEvent::Done { pages: page - 1 });
    }
}

async fn save_page(
    document: &mut stepbrother_core::DocumentStream,
    path: &Path,
    source: ScanSource,
    page: u32,
    cancel: &Arc<AtomicBool>,
) -> Result<u64> {
    if source == ScanSource::Platen && page > 1 {
        bail!("the scanner returned more than one platen page");
    }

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

    let rows: [(&str, String); 6] = [
        ("Source", source_label(SOURCES[app.source_idx]).to_owned()),
        ("DPI", app.dpi_input.clone()),
        ("Format", FORMATS[app.format_idx].as_str().to_owned()),
        ("Color", color_label(COLOR_MODES[app.color_idx]).to_owned()),
        ("Page size", PAGE_SIZES[app.page_size_idx].to_owned()),
        ("Output", app.out_input.clone()),
    ];
    let focuses = [
        Focus::Source,
        Focus::Dpi,
        Focus::Format,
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
        "Tab: next field | Enter: connect / confirm | Left/Right: change value | Ctrl+S: scan | Ctrl+R: refresh | Esc: cancel or quit | Ctrl+Q: quit",
    )
    .alignment(Alignment::Center)
    .block(Block::default().borders(Borders::ALL));
    frame.render_widget(footer, chunks[3]);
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
        for _ in 0..7 {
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
        app.handle_key(key(KeyCode::Right));
        assert_eq!(SOURCES[app.source_idx], ScanSource::AdfSimplex);
        app.handle_key(key(KeyCode::Right));
        app.handle_key(key(KeyCode::Right));
        assert_eq!(SOURCES[app.source_idx], ScanSource::Platen);
        app.handle_key(key(KeyCode::Left));
        assert_eq!(SOURCES[app.source_idx], ScanSource::AdfDuplex);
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
        tx.send(ScanEvent::Done { pages: 1 }).expect("send done");
        drain_scan_events(&mut app);

        assert!(!app.busy());
        assert!(app.log.iter().any(|line| line.contains("page one")));
        assert!(app.log.iter().any(|line| line.contains("Scan complete")));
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

        let out = std::env::temp_dir().join(format!(
            "stepbrother-tui-test-{}/scan.jpg",
            std::process::id()
        ));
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
            format: FormatArg::Jpeg,
            out: out.clone(),
        };

        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(run_scan(job, Arc::new(AtomicBool::new(false)), tx));

        let mut done = false;
        while let Ok(Some(event)) = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
            match event {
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

        let saved = tokio::fs::read(&out).await.expect("saved page");
        assert_eq!(saved, vec![0xFF, 0xD8, 0xFF, 0xD9]);
        let _ = tokio::fs::remove_dir_all(out.parent().expect("test dir")).await;
    }
}
