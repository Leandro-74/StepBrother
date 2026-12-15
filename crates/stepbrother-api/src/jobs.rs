use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde::Serialize;
use stepbrother_core::{ColorMode, ScanSettings, ScanSource};
use stepbrother_escl::{AdfState, EsclClient};
use tokio::io::AsyncWriteExt;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum JobState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PageView {
    pub page: usize,
    pub content_type: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct JobView {
    pub id: String,
    pub device: String,
    pub state: JobState,
    pub created_at: String,
    pub pages: Vec<PageView>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestedSource {
    Auto,
    Explicit(ScanSource),
}

#[derive(Debug, Clone)]
pub(crate) struct ScanJobRequest {
    pub device: String,
    pub source: RequestedSource,
    pub resolution_dpi: u32,
    pub color_mode: ColorMode,
    pub page_size: String,
    pub output_format: String,
}

pub(crate) struct PageRecord {
    pub page: usize,
    pub path: PathBuf,
    pub content_type: String,
    pub bytes: u64,
}

pub(crate) struct JobRecord {
    pub id: String,
    pub device: String,
    pub created_at: String,
    pub dpi: u32,
    pub dir: PathBuf,
    pub cancel: Arc<AtomicBool>,
    state: Mutex<JobState>,
    pages: Mutex<Vec<PageRecord>>,
    error: Mutex<Option<String>>,
}

impl JobRecord {
    pub(crate) fn new(
        id: String,
        device: String,
        created_at: String,
        dpi: u32,
        dir: PathBuf,
    ) -> Self {
        Self {
            id,
            device,
            created_at,
            dpi,
            dir,
            cancel: Arc::new(AtomicBool::new(false)),
            state: Mutex::new(JobState::Queued),
            pages: Mutex::new(Vec::new()),
            error: Mutex::new(None),
        }
    }

    pub(crate) async fn view(&self) -> JobView {
        JobView {
            id: self.id.clone(),
            device: self.device.clone(),
            state: *self.state.lock().expect("job state lock"),
            created_at: self.created_at.clone(),
            pages: self
                .pages
                .lock()
                .expect("job pages lock")
                .iter()
                .map(|page| PageView {
                    page: page.page,
                    content_type: page.content_type.clone(),
                    bytes: page.bytes,
                })
                .collect(),
            error: self.error.lock().expect("job error lock").clone(),
        }
    }

    pub(crate) fn state(&self) -> JobState {
        *self.state.lock().expect("job state lock")
    }

    pub(crate) fn page(&self, page: usize) -> Option<PageRecord> {
        self.pages
            .lock()
            .expect("job pages lock")
            .iter()
            .find(|item| item.page == page)
            .map(|item| PageRecord {
                page: item.page,
                path: item.path.clone(),
                content_type: item.content_type.clone(),
                bytes: item.bytes,
            })
    }

    pub(crate) fn pages_snapshot(&self) -> Vec<PageRecord> {
        self.pages
            .lock()
            .expect("job pages lock")
            .iter()
            .map(|item| PageRecord {
                page: item.page,
                path: item.path.clone(),
                content_type: item.content_type.clone(),
                bytes: item.bytes,
            })
            .collect()
    }

    fn set_state(&self, state: JobState, events: &broadcast::Sender<String>, event: &str) {
        *self.state.lock().expect("job state lock") = state;
        let payload = serde_json::json!({
            "job_id": self.id,
            "state": state,
            "pages_completed": self.pages.lock().expect("job pages lock").len(),
        });
        let _ = events.send(serde_json::json!({ "event": event, "data": payload }).to_string());
    }

    fn fail(&self, events: &broadcast::Sender<String>, message: String) {
        *self.error.lock().expect("job error lock") = Some(message.clone());
        self.set_state(JobState::Failed, events, "job.failed");
        let _ = events.send(
            serde_json::json!({
                "event": "job.failed",
                "data": { "job_id": self.id, "error": message },
            })
            .to_string(),
        );
    }
}

#[derive(Default)]
pub(crate) struct JobStore {
    map: Mutex<HashMap<String, Arc<JobRecord>>>,
}

impl JobStore {
    pub(crate) fn insert(&self, record: Arc<JobRecord>) {
        self.map
            .lock()
            .expect("job store lock")
            .insert(record.id.clone(), record);
    }

    pub(crate) fn get(&self, id: &str) -> Option<Arc<JobRecord>> {
        self.map.lock().expect("job store lock").get(id).cloned()
    }

    pub(crate) fn list(&self) -> Vec<Arc<JobRecord>> {
        let mut jobs: Vec<Arc<JobRecord>> = self
            .map
            .lock()
            .expect("job store lock")
            .values()
            .cloned()
            .collect();
        jobs.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        jobs
    }
}

pub(crate) async fn run(
    record: Arc<JobRecord>,
    request: ScanJobRequest,
    events: broadcast::Sender<String>,
) {
    record.set_state(JobState::Running, &events, "job.running");

    let client = match EsclClient::new(&request.device) {
        Ok(client) => client,
        Err(error) => {
            record.fail(&events, format!("invalid scanner URL: {error}"));
            return;
        }
    };
    let capabilities = match client.capabilities().await {
        Ok(capabilities) => capabilities,
        Err(error) => {
            record.fail(
                &events,
                format!("failed to read scanner capabilities: {error}"),
            );
            return;
        }
    };

    let source = match request.source {
        RequestedSource::Auto => match client.status().await {
            Ok(status) => auto_source(status.adf_state),
            Err(error) => {
                record.fail(&events, format!("failed to read scanner status: {error}"));
                return;
            }
        },
        RequestedSource::Explicit(source) => source,
    };

    let settings = ScanSettings {
        source,
        resolution_dpi: request.resolution_dpi,
        color_mode: request.color_mode,
        page_size: request.page_size.clone(),
        output_format: request.output_format.clone(),
    };
    if let Err(error) = stepbrother_escl::scan_settings_xml(&capabilities, &settings) {
        record.fail(&events, format!("unsupported scan settings: {error}"));
        return;
    }

    let job_url = match client
        .start_scan_with_capabilities(&capabilities, &settings)
        .await
    {
        Ok(url) => url,
        Err(error) => {
            record.fail(&events, format!("failed to create scan job: {error}"));
            return;
        }
    };

    if let Err(error) = std::fs::create_dir_all(&record.dir) {
        record.fail(&events, format!("failed to create job folder: {error}"));
        return;
    }

    let mut page_number = 1_usize;
    loop {
        if record.cancel.load(Ordering::SeqCst) {
            let _ = client.cancel(&job_url).await;
            record.set_state(JobState::Cancelled, &events, "job.cancelled");
            return;
        }

        match client.next_document(&job_url).await {
            Ok(Some(mut document)) => {
                let extension = content_type_extension(&document.content_type)
                    .unwrap_or_else(|| requested_extension(&request.output_format));
                let path = record.dir.join(format!("page-{page_number}.{extension}"));
                match save_page(&mut document, &path, &record.cancel).await {
                    Ok(bytes) => {
                        record
                            .pages
                            .lock()
                            .expect("job pages lock")
                            .push(PageRecord {
                                page: page_number,
                                path: path.clone(),
                                content_type: document.content_type.clone(),
                                bytes,
                            });
                        let payload = serde_json::json!({
                            "job_id": record.id,
                            "state": JobState::Running,
                            "pages_completed": page_number,
                        });
                        let _ = events.send(
                            serde_json::json!({ "event": "job.progress", "data": payload })
                                .to_string(),
                        );
                        page_number += 1;
                    }
                    Err(error) => {
                        let _ = client.cancel(&job_url).await;
                        let _ = tokio::fs::remove_file(&path).await;
                        if record.cancel.load(Ordering::SeqCst) {
                            record.set_state(JobState::Cancelled, &events, "job.cancelled");
                        } else {
                            record.fail(&events, format!("{error:#}"));
                        }
                        return;
                    }
                }
            }
            Ok(None) => break,
            Err(error) => {
                let _ = client.cancel(&job_url).await;
                record.fail(
                    &events,
                    format!("failed while fetching the next page: {error}"),
                );
                return;
            }
        }
    }

    let _ = client.cancel(&job_url).await;
    if record.pages.lock().expect("job pages lock").is_empty() {
        record.fail(&events, "the scanner returned no pages".to_owned());
    } else {
        record.set_state(JobState::Completed, &events, "job.completed");
    }
}

async fn save_page(
    document: &mut stepbrother_core::DocumentStream,
    path: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<u64> {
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

fn auto_source(adf_state: Option<AdfState>) -> ScanSource {
    match adf_state {
        Some(AdfState::Loaded) | Some(AdfState::Processing) => ScanSource::AdfSimplex,
        _ => ScanSource::Platen,
    }
}

fn content_type_extension(content_type: &str) -> Option<&'static str> {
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

fn requested_extension(output_format: &str) -> &'static str {
    match output_format.trim().to_ascii_lowercase().as_str() {
        "pdf" | "application/pdf" => "pdf",
        "png" | "image/png" => "png",
        "tiff" | "tif" | "image/tiff" => "tiff",
        _ => "jpg",
    }
}

/// Formats seconds since the Unix epoch as RFC 3339 UTC.
pub(crate) fn format_rfc3339_utc(epoch_secs: u64) -> String {
    let days = (epoch_secs / 86_400) as i64;
    let secs = epoch_secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

pub(crate) fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    format_rfc3339_utc(secs)
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    // Howard Hinnant's civil_from_days algorithm (public-domain algorithm).
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_epoch_as_rfc3339() {
        assert_eq!(format_rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_rfc3339_utc(1_735_689_600), "2025-01-01T00:00:00Z");
        assert_eq!(
            format_rfc3339_utc(1_735_689_600 + 86_400 + 3661),
            "2025-01-02T01:01:01Z"
        );
    }
}
