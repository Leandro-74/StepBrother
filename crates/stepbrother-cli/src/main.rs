use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use futures_util::StreamExt;
use stepbrother_core::{ColorMode, DocumentStream, ScanSettings, ScanSource};
use stepbrother_escl::{AdfState, EsclClient};
use tokio::io::AsyncWriteExt;

mod config;
mod pdf;
mod tui;

#[derive(Debug, Parser)]
#[command(
    name = "stepbrother",
    version,
    about = "Discover, inspect and operate network scanners"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print local environment and build diagnostics.
    Doctor,

    /// Discover eSCL scanners by listening to mDNS announcements.
    /// Passive only: no device is contacted.
    Discover {
        /// Seconds to listen for announcements.
        #[arg(long, default_value_t = 5)]
        timeout: u64,
    },

    /// Show the scanner capabilities reported by the device.
    Capabilities {
        /// Scanner base URL, for example http://192.0.2.50.
        #[arg(long)]
        device: String,
    },

    /// Show the current scanner status.
    Status {
        /// Scanner base URL, for example http://192.0.2.50.
        #[arg(long)]
        device: String,
    },

    /// Scan pages from a network scanner.
    Scan {
        /// Scanner base URL, for example http://192.0.2.50.
        #[arg(long)]
        device: String,

        /// Input source. `auto` uses the ADF when paper is loaded, otherwise the platen.
        #[arg(long, value_enum, default_value_t = SourceArg::Platen)]
        source: SourceArg,

        /// Resolution in dots per inch.
        #[arg(long, default_value_t = 200)]
        dpi: u32,

        /// Output format.
        #[arg(long, value_enum, default_value_t = FormatArg::Jpeg)]
        format: FormatArg,

        /// Color mode.
        #[arg(long, value_enum, default_value_t = ColorArg::Color)]
        color: ColorArg,

        /// Page size.
        #[arg(long, value_enum, default_value_t = PageSizeArg::A4)]
        page_size: PageSizeArg,

        /// Output file for the platen or output directory for the ADF.
        /// A path with an extension is treated as a file.
        #[arg(long)]
        out: PathBuf,
    },

    /// Open the interactive terminal UI.
    Tui {
        /// Scanner base URL, for example http://192.0.2.50.
        /// Defaults to the URL saved in the config file.
        #[arg(long)]
        device: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum SourceArg {
    Auto,
    Platen,
    Adf,
    AdfDuplex,
}

impl From<SourceArg> for ScanSource {
    fn from(value: SourceArg) -> Self {
        match value {
            // `Auto` is resolved from the scanner status before conversion.
            SourceArg::Auto | SourceArg::Platen => Self::Platen,
            SourceArg::Adf => Self::AdfSimplex,
            SourceArg::AdfDuplex => Self::AdfDuplex,
        }
    }
}

/// Pick the scan source for `auto` mode from the reported ADF state:
/// ADF when paper is loaded or feeding, platen otherwise.
pub(crate) fn auto_source(adf_state: Option<AdfState>) -> ScanSource {
    match adf_state {
        Some(AdfState::Loaded) | Some(AdfState::Processing) => ScanSource::AdfSimplex,
        _ => ScanSource::Platen,
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum FormatArg {
    Jpeg,
    Pdf,
}

impl FormatArg {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Jpeg => "jpeg",
            Self::Pdf => "pdf",
        }
    }

    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Pdf => "pdf",
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ColorArg {
    Color,
    Grayscale,
    BlackAndWhite,
}

impl From<ColorArg> for ColorMode {
    fn from(value: ColorArg) -> Self {
        match value {
            ColorArg::Color => Self::Color,
            ColorArg::Grayscale => Self::Grayscale,
            ColorArg::BlackAndWhite => Self::BlackAndWhite,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum PageSizeArg {
    A4,
    A5,
    Letter,
    Legal,
}

impl PageSizeArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::A4 => "a4",
            Self::A5 => "a5",
            Self::Letter => "letter",
            Self::Legal => "legal",
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Some(Command::Doctor) => {
            println!("stepbrother {}", env!("CARGO_PKG_VERSION"));
            println!("stage: M0 (eSCL proof of concept)");
            println!("os: {}", std::env::consts::OS);
            println!("arch: {}", std::env::consts::ARCH);
        }
        Some(Command::Discover { timeout }) => {
            if timeout == 0 {
                bail!("timeout must be greater than 0");
            }
            println!(
                "Listening for eSCL scanners for {timeout}s (passive mDNS; no device will be contacted)..."
            );
            let found = tokio::task::spawn_blocking(move || {
                stepbrother_escl::discover(Duration::from_secs(timeout))
            })
            .await
            .context("discovery task failed")?
            .context("discovery failed")?;

            if found.is_empty() {
                println!("No eSCL scanners found.");
            } else {
                for (index, scanner) in found.iter().enumerate() {
                    println!(
                        "{}. {} — {} (port {}, hostname {})",
                        index + 1,
                        scanner.name,
                        scanner.base_url(),
                        scanner.port,
                        scanner.hostname,
                    );
                }
            }
        }
        Some(Command::Capabilities { device }) => {
            let client = EsclClient::new(&device).context("invalid scanner URL")?;
            let capabilities = client
                .capabilities()
                .await
                .context("failed to read scanner capabilities")?;

            println!("Device: {}", capabilities.make_and_model);
            println!("Manufacturer: {}", capabilities.manufacturer);
            println!("eSCL version: {}", capabilities.version);
            println!("Sources:");

            for source in &capabilities.sources {
                println!(
                    "  {}: max {}x{} (1/300 in), resolutions {}, formats {}, colors {}",
                    source_name(source.source),
                    source.max_width,
                    source.max_height,
                    join_numbers(&source.resolutions),
                    join_strings(&source.formats),
                    join_colors(&source.color_modes),
                );
            }
        }
        Some(Command::Status { device }) => {
            let client = EsclClient::new(&device).context("invalid scanner URL")?;
            let status = client
                .status()
                .await
                .context("failed to read scanner status")?;

            println!("State: {:?}", status.state);
            if let Some(adf_state) = status.adf_state {
                println!("ADF: {adf_state:?}");
            }
        }
        Some(Command::Scan {
            device,
            source,
            dpi,
            format,
            color,
            page_size,
            out,
        }) => {
            if dpi == 0 {
                bail!("dpi must be greater than 0");
            }
            validate_output_extension(&out, format)?;

            let client = EsclClient::new(&device).context("invalid scanner URL")?;
            let capabilities = client
                .capabilities()
                .await
                .context("failed to read scanner capabilities")?;
            let source: ScanSource = match source {
                SourceArg::Auto => {
                    let status = client
                        .status()
                        .await
                        .context("failed to read scanner status")?;
                    let resolved = auto_source(status.adf_state);
                    println!("Source: {} (auto)", source_name(resolved));
                    resolved
                }
                other => other.into(),
            };
            let settings = ScanSettings {
                source,
                resolution_dpi: dpi,
                color_mode: color.into(),
                page_size: page_size.as_str().to_owned(),
                output_format: format.as_str().to_owned(),
            };

            let job_url = client
                .start_scan_with_capabilities(&capabilities, &settings)
                .await
                .context("failed to create scan job")?;
            println!("Job: {job_url}");

            let mut page = 1;
            loop {
                match client.next_document(&job_url).await {
                    Ok(Some(mut document)) => {
                        let extension = match content_type_extension(&document.content_type) {
                            Some(extension) => {
                                if extension != format.extension() {
                                    eprintln!(
                                        "warning: scanner returned {} instead of {}; saving with .{extension} extension",
                                        document.content_type,
                                        format.as_str()
                                    );
                                }
                                extension
                            }
                            None => format.extension(),
                        };
                        let path = output_path(&out, page, source, extension);
                        match save_document(&mut document, &path, source, page).await {
                            Ok(bytes) => {
                                println!(
                                    "Saved {} ({} bytes, {})",
                                    path.display(),
                                    bytes,
                                    document.content_type
                                );
                                page += 1;
                            }
                            Err(error) => {
                                let _ = client.cancel(&job_url).await;
                                let _ = tokio::fs::remove_file(&path).await;
                                return Err(error);
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        let _ = client.cancel(&job_url).await;
                        return Err(error).context("failed while fetching the next page");
                    }
                }
            }

            if let Err(error) = client.cancel(&job_url).await {
                eprintln!("warning: failed to cancel scan job: {error}");
            }

            if page == 1 {
                bail!("the scanner returned no pages");
            }
            println!("Scanned {} page(s)", page - 1);
        }
        Some(Command::Tui { device }) => {
            tui::run(device).await?;
        }
        None => {
            println!("stepbrother {} - use --help", env!("CARGO_PKG_VERSION"));
        }
    }

    Ok(())
}

async fn save_document(
    document: &mut DocumentStream,
    path: &Path,
    source: ScanSource,
    page: u32,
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

fn validate_output_extension(out: &Path, format: FormatArg) -> Result<()> {
    if let Some(extension) = out.extension().and_then(|value| value.to_str()) {
        let extension = extension.to_ascii_lowercase();
        let matches = match format {
            FormatArg::Jpeg => extension == "jpg" || extension == "jpeg",
            FormatArg::Pdf => extension == "pdf",
        };
        if !matches {
            bail!(
                "output extension .{extension} does not match format {}",
                format.as_str()
            );
        }
    }
    Ok(())
}

pub(crate) fn content_type_extension(content_type: &str) -> Option<&'static str> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match mime.as_str() {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "application/pdf" | "application/x-pdf" => Some("pdf"),
        "image/png" => Some("png"),
        "image/tiff" | "image/tif" => Some("tiff"),
        _ => None,
    }
}

pub(crate) fn output_path(out: &Path, page: u32, source: ScanSource, extension: &str) -> PathBuf {
    if source == ScanSource::Platen {
        if out.extension().is_some() {
            let mut path = out.to_path_buf();
            path.set_extension(extension);
            return path;
        }
        return out.join(format!("page-{page}.{extension}"));
    }

    if out.extension().is_some() {
        let parent = out.parent().unwrap_or_else(|| Path::new(""));
        let stem = out
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("page");
        return parent.join(format!("{stem}-{page}.{extension}"));
    }

    out.join(format!("page-{page}.{extension}"))
}

fn source_name(source: ScanSource) -> &'static str {
    match source {
        ScanSource::Platen => "Platen",
        ScanSource::AdfSimplex => "ADF simplex",
        ScanSource::AdfDuplex => "ADF duplex",
    }
}

fn join_numbers(values: &[u32]) -> String {
    values
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn join_strings(values: &[String]) -> String {
    values.join(", ")
}

fn join_colors(values: &[ColorMode]) -> String {
    values
        .iter()
        .map(|value| match value {
            ColorMode::Color => "color",
            ColorMode::Grayscale => "grayscale",
            ColorMode::BlackAndWhite => "black-and-white",
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platen_uses_explicit_file_name() {
        let path = output_path(Path::new("scan.jpg"), 1, ScanSource::Platen, "jpg");
        assert_eq!(path, PathBuf::from("scan.jpg"));
    }

    #[test]
    fn platen_uses_directory_when_no_extension() {
        let path = output_path(Path::new("scans"), 1, ScanSource::Platen, "pdf");
        assert_eq!(path, PathBuf::from("scans/page-1.pdf"));
    }

    #[test]
    fn adf_uses_numbered_pages() {
        let path = output_path(Path::new("scan.jpg"), 2, ScanSource::AdfSimplex, "jpg");
        assert_eq!(path, PathBuf::from("scan-2.jpg"));

        let path = output_path(Path::new("scans"), 2, ScanSource::AdfSimplex, "pdf");
        assert_eq!(path, PathBuf::from("scans/page-2.pdf"));
    }

    #[test]
    fn auto_source_follows_adf_state() {
        assert_eq!(auto_source(Some(AdfState::Loaded)), ScanSource::AdfSimplex);
        assert_eq!(
            auto_source(Some(AdfState::Processing)),
            ScanSource::AdfSimplex
        );
        assert_eq!(auto_source(Some(AdfState::Empty)), ScanSource::Platen);
        assert_eq!(auto_source(Some(AdfState::Jam)), ScanSource::Platen);
        assert_eq!(auto_source(None), ScanSource::Platen);
    }

    #[test]
    fn rejects_output_extension_mismatching_format() {
        assert!(validate_output_extension(Path::new("scan.png"), FormatArg::Jpeg).is_err());
        assert!(validate_output_extension(Path::new("scan.jpg"), FormatArg::Pdf).is_err());
        assert!(validate_output_extension(Path::new("scan.jpeg"), FormatArg::Jpeg).is_ok());
        assert!(validate_output_extension(Path::new("scans"), FormatArg::Pdf).is_ok());
    }

    #[test]
    fn maps_content_type_to_extension() {
        assert_eq!(content_type_extension("image/jpeg"), Some("jpg"));
        assert_eq!(
            content_type_extension("image/jpeg; charset=binary"),
            Some("jpg")
        );
        assert_eq!(content_type_extension("application/pdf"), Some("pdf"));
        assert_eq!(content_type_extension("image/png"), Some("png"));
        assert_eq!(content_type_extension("application/octet-stream"), None);
    }
}
