//! Local HTTP API for StepBrother.
//!
//! The API is a thin application-layer service on top of
//! `stepbrother-escl`: clients pass a device URL per request (there is
//! no device registry yet), scan jobs run asynchronously, and finished
//! pages can be downloaded or assembled into a single PDF.

pub mod jobs;
pub mod pdf;

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, Request, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response, Sse, sse::Event},
    routing::{get, post},
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use stepbrother_core::{ColorMode, ScanSource, ScannerError};
use stepbrother_escl::{EsclClient, discover};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;

use jobs::{JobRecord, JobStore, RequestedSource, ScanJobRequest};

const BROADCAST_CAPACITY: usize = 256;

struct ApiState {
    jobs: JobStore,
    token: Option<String>,
    loopback_only: bool,
    events: broadcast::Sender<String>,
}

type ApiResult<T> = std::result::Result<T, Response>;

/// Builds the API router with no authentication token and loopback
/// `Host` validation enabled.
pub fn router(token: Option<String>) -> Router {
    router_with_options(token, true)
}

fn router_with_options(token: Option<String>, loopback_only: bool) -> Router {
    let (events, _) = broadcast::channel(BROADCAST_CAPACITY);
    let state = Arc::new(ApiState {
        jobs: JobStore::default(),
        token,
        loopback_only,
        events,
    });

    let protected = Router::new()
        .route("/v1/discover", get(discover_handler))
        .route("/v1/devices/capabilities", get(capabilities_handler))
        .route("/v1/devices/status", get(status_handler))
        .route("/v1/scans", post(create_scan_handler))
        .route("/v1/jobs", get(list_jobs_handler))
        .route("/v1/jobs/{id}", get(get_job_handler))
        .route("/v1/jobs/{id}/cancel", post(cancel_job_handler))
        .route("/v1/jobs/{id}/pages/{page}", get(download_page_handler))
        .route("/v1/jobs/{id}/document.pdf", get(download_document_handler))
        .route("/v1/events", get(events_handler))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            auth_middleware,
        ));

    Router::new()
        .route("/v1/health", get(health_handler))
        .merge(protected)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            host_middleware,
        ))
        .with_state(state)
}

/// Serves the API until Ctrl+C.
///
/// Binding to a non-loopback address requires a token; when a token is
/// configured every route except `/v1/health` requires
/// `Authorization: Bearer <token>`.
pub async fn serve(host: &str, port: u16, token: Option<String>) -> Result<()> {
    let loopback = is_loopback_host(host);
    if !loopback && token.as_deref().is_none_or(|value| value.is_empty()) {
        bail!("a token is required when binding to a non-loopback address (--token)");
    }

    let listener = TcpListener::bind((host, port))
        .await
        .with_context(|| format!("failed to bind {host}:{port}"))?;
    let local_addr = listener
        .local_addr()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|_| format!("{host}:{port}"));
    println!("StepBrother API listening on http://{local_addr}");
    if loopback {
        println!("Loopback bind: local clients only. Use --token before exposing this API.");
    }

    axum::serve(listener, router_with_options(token, loopback))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .context("API server failed")?;
    Ok(())
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

fn new_job_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("job_{nanos:x}_{}_{n}", std::process::id())
}

fn problem(status: StatusCode, title: &str, detail: String, code: &str) -> Response {
    (
        status,
        Json(json!({
            "type": "about:blank",
            "title": title,
            "status": status.as_u16(),
            "detail": detail,
            "code": code,
        })),
    )
        .into_response()
}

fn upstream_problem(error: ScannerError) -> Response {
    let (status, code) = match &error {
        ScannerError::InvalidRequest(_) => (StatusCode::BAD_REQUEST, "InvalidRequest"),
        ScannerError::UnsupportedCapability(_) => {
            (StatusCode::BAD_REQUEST, "UnsupportedCapability")
        }
        ScannerError::AuthenticationRequired => {
            (StatusCode::UNAUTHORIZED, "AuthenticationRequired")
        }
        ScannerError::DeviceBusy => (StatusCode::CONFLICT, "DeviceBusy"),
        ScannerError::DeviceWarmingUp => (StatusCode::SERVICE_UNAVAILABLE, "DeviceWarmingUp"),
        ScannerError::DeviceOffline => (StatusCode::BAD_GATEWAY, "DeviceOffline"),
        ScannerError::Timeout(_) => (StatusCode::GATEWAY_TIMEOUT, "Timeout"),
        _ => (StatusCode::BAD_GATEWAY, "ProtocolError"),
    };
    problem(status, "Scanner error", error.to_string(), code)
}

async fn auth_middleware(
    State(state): State<Arc<ApiState>>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if let Some(token) = &state.token {
        let provided = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if provided != format!("Bearer {token}") {
            return problem(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "a valid bearer token is required".to_owned(),
                "Unauthorized",
            );
        }
    }
    next.run(request).await
}

async fn host_middleware(
    State(state): State<Arc<ApiState>>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if state.loopback_only {
        let host = request
            .headers()
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let host_without_port = if let Some(end) = host.find(']') {
            &host[..=end]
        } else {
            host.split(':').next().unwrap_or_default()
        };
        if !matches!(
            host_without_port,
            "localhost" | "127.0.0.1" | "::1" | "[::1]"
        ) {
            return problem(
                StatusCode::FORBIDDEN,
                "Forbidden",
                "the Host header is not a loopback name".to_owned(),
                "ForbiddenHost",
            );
        }
    }
    next.run(request).await
}

async fn health_handler() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

#[derive(Debug, Deserialize)]
struct DiscoverQuery {
    timeout_secs: Option<u64>,
}

#[derive(Debug, Serialize)]
struct DiscoveredDevice {
    name: String,
    hostname: String,
    addresses: Vec<String>,
    port: u16,
    secure: bool,
    base_url: String,
}

async fn discover_handler(
    Query(query): Query<DiscoverQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let timeout_secs = query.timeout_secs.unwrap_or(5);
    if timeout_secs == 0 || timeout_secs > 30 {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "Invalid timeout",
            "timeout_secs must be between 1 and 30".to_owned(),
            "InvalidTimeout",
        ));
    }
    let found = tokio::task::spawn_blocking(move || discover(Duration::from_secs(timeout_secs)))
        .await
        .map_err(|error| {
            problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Discovery failed",
                format!("discovery task failed: {error}"),
                "DiscoveryFailed",
            )
        })?
        .map_err(upstream_problem)?;

    let devices: Vec<DiscoveredDevice> = found
        .iter()
        .map(|scanner| DiscoveredDevice {
            name: scanner.name.clone(),
            hostname: scanner.hostname.clone(),
            addresses: scanner
                .addresses
                .iter()
                .map(|addr| addr.to_string())
                .collect(),
            port: scanner.port,
            secure: scanner.secure,
            base_url: scanner.base_url(),
        })
        .collect();
    Ok(Json(json!({ "devices": devices })))
}

#[derive(Debug, Deserialize)]
struct DeviceQuery {
    device: String,
}

fn source_label(source: ScanSource) -> &'static str {
    match source {
        ScanSource::Platen => "platen",
        ScanSource::AdfSimplex => "adf",
        ScanSource::AdfDuplex => "adf_duplex",
    }
}

fn color_label(color: ColorMode) -> &'static str {
    match color {
        ColorMode::Color => "color",
        ColorMode::Grayscale => "grayscale",
        ColorMode::BlackAndWhite => "black_and_white",
    }
}

async fn capabilities_handler(
    Query(query): Query<DeviceQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let client = EsclClient::new(&query.device).map_err(|error| {
        problem(
            StatusCode::BAD_REQUEST,
            "Invalid device URL",
            error.to_string(),
            "InvalidDeviceUrl",
        )
    })?;
    let capabilities = client.capabilities().await.map_err(upstream_problem)?;

    let sources: Vec<serde_json::Value> = capabilities
        .sources
        .iter()
        .map(|source| {
            json!({
                "source": source_label(source.source),
                "max_width": source.max_width,
                "max_height": source.max_height,
                "resolutions": source.resolutions,
                "formats": source.formats,
                "color_modes": source
                    .color_modes
                    .iter()
                    .map(|mode| color_label(*mode))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();

    Ok(Json(json!({
        "device": capabilities.make_and_model,
        "manufacturer": capabilities.manufacturer,
        "version": capabilities.version,
        "sources": sources,
    })))
}

async fn status_handler(Query(query): Query<DeviceQuery>) -> ApiResult<Json<serde_json::Value>> {
    let client = EsclClient::new(&query.device).map_err(|error| {
        problem(
            StatusCode::BAD_REQUEST,
            "Invalid device URL",
            error.to_string(),
            "InvalidDeviceUrl",
        )
    })?;
    let status = client.status().await.map_err(upstream_problem)?;

    Ok(Json(json!({
        "state": format!("{:?}", status.state),
        "adf_state": status.adf_state.map(|state| format!("{state:?}")),
    })))
}

#[derive(Debug, Deserialize)]
struct CreateScanBody {
    device: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    resolution_dpi: Option<u32>,
    #[serde(default)]
    color_mode: Option<String>,
    #[serde(default)]
    page_size: Option<String>,
    #[serde(default)]
    output_format: Option<String>,
}

fn parse_source(value: &str) -> std::result::Result<RequestedSource, Response> {
    match value.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(RequestedSource::Auto),
        "platen" => Ok(RequestedSource::Explicit(ScanSource::Platen)),
        "adf" => Ok(RequestedSource::Explicit(ScanSource::AdfSimplex)),
        "adf_duplex" | "adf-duplex" => Ok(RequestedSource::Explicit(ScanSource::AdfDuplex)),
        _ => Err(problem(
            StatusCode::BAD_REQUEST,
            "Invalid source",
            format!("unsupported source '{value}'"),
            "InvalidSource",
        )),
    }
}

fn parse_color_mode(value: &str) -> std::result::Result<ColorMode, Response> {
    match value.trim().to_ascii_lowercase().as_str() {
        "color" => Ok(ColorMode::Color),
        "grayscale" => Ok(ColorMode::Grayscale),
        "black_and_white" | "black-and-white" => Ok(ColorMode::BlackAndWhite),
        _ => Err(problem(
            StatusCode::BAD_REQUEST,
            "Invalid color mode",
            format!("unsupported color_mode '{value}'"),
            "InvalidColorMode",
        )),
    }
}

async fn create_scan_handler(
    State(state): State<Arc<ApiState>>,
    Json(body): Json<CreateScanBody>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    if let Err(error) = EsclClient::new(&body.device) {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "Invalid device URL",
            error.to_string(),
            "InvalidDeviceUrl",
        ));
    }
    let source = parse_source(body.source.as_deref().unwrap_or("platen"))?;
    let color_mode = parse_color_mode(body.color_mode.as_deref().unwrap_or("color"))?;
    let dpi = body.resolution_dpi.unwrap_or(200);
    if dpi == 0 {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "Invalid resolution",
            "resolution_dpi must be greater than 0".to_owned(),
            "InvalidResolution",
        ));
    }
    let page_size = body.page_size.clone().unwrap_or_else(|| "a4".to_owned());
    if !matches!(
        page_size.trim().to_ascii_lowercase().as_str(),
        "a4" | "a5" | "letter" | "legal"
    ) {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "Invalid page size",
            format!("unsupported page_size '{page_size}'"),
            "InvalidPageSize",
        ));
    }
    let output_format = body
        .output_format
        .clone()
        .unwrap_or_else(|| "jpeg".to_owned());
    if !matches!(
        output_format.trim().to_ascii_lowercase().as_str(),
        "jpeg" | "jpg" | "pdf" | "png" | "tiff" | "tif"
    ) {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "Invalid output format",
            format!("unsupported output_format '{output_format}'"),
            "InvalidOutputFormat",
        ));
    }

    let id = new_job_id();
    let dir = std::env::temp_dir()
        .join("stepbrother-api")
        .join(id.clone());
    if let Err(error) = tokio::fs::create_dir_all(&dir).await {
        return Err(problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to create job folder",
            error.to_string(),
            "CreateJobFailed",
        ));
    }

    let record = Arc::new(JobRecord::new(
        id.clone(),
        body.device.clone(),
        jobs::now_rfc3339(),
        dpi,
        dir,
    ));
    state.jobs.insert(Arc::clone(&record));
    let _ = state.events.send(
        json!({
            "event": "job.created",
            "data": { "job_id": id, "state": "queued" },
        })
        .to_string(),
    );

    let request = ScanJobRequest {
        device: body.device,
        source,
        resolution_dpi: dpi,
        color_mode,
        page_size,
        output_format,
    };
    tokio::spawn(jobs::run(record.clone(), request, state.events.clone()));

    let view = record.view().await;
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::to_value(view).unwrap_or(serde_json::Value::Null)),
    ))
}

async fn list_jobs_handler(State(state): State<Arc<ApiState>>) -> Json<serde_json::Value> {
    let mut views = Vec::new();
    for record in state.jobs.list() {
        views.push(serde_json::to_value(record.view().await).unwrap_or(serde_json::Value::Null));
    }
    Json(json!({ "jobs": views }))
}

fn job_not_found(id: &str) -> Response {
    problem(
        StatusCode::NOT_FOUND,
        "Job not found",
        format!("no job with id '{id}'"),
        "JobNotFound",
    )
}

async fn get_job_handler(
    State(state): State<Arc<ApiState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let record = state.jobs.get(&id).ok_or_else(|| job_not_found(&id))?;
    Ok(Json(
        serde_json::to_value(record.view().await).unwrap_or(serde_json::Value::Null),
    ))
}

async fn cancel_job_handler(
    State(state): State<Arc<ApiState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let record = state.jobs.get(&id).ok_or_else(|| job_not_found(&id))?;
    record.cancel.store(true, Ordering::SeqCst);
    Ok(Json(
        serde_json::to_value(record.view().await).unwrap_or(serde_json::Value::Null),
    ))
}

async fn download_page_handler(
    State(state): State<Arc<ApiState>>,
    Path((id, page)): Path<(String, usize)>,
) -> ApiResult<Response> {
    let record = state.jobs.get(&id).ok_or_else(|| job_not_found(&id))?;
    let page_record = record.page(page).ok_or_else(|| {
        problem(
            StatusCode::NOT_FOUND,
            "Page not found",
            format!("job '{id}' has no page {page}"),
            "PageNotFound",
        )
    })?;
    let bytes = tokio::fs::read(&page_record.path).await.map_err(|error| {
        problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to read page",
            error.to_string(),
            "ReadPageFailed",
        )
    })?;

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        page_record
            .content_type
            .parse()
            .unwrap_or_else(|_| "application/octet-stream".parse().unwrap()),
    );
    Ok((StatusCode::OK, headers, Body::from(bytes)).into_response())
}

async fn download_document_handler(
    State(state): State<Arc<ApiState>>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let record = state.jobs.get(&id).ok_or_else(|| job_not_found(&id))?;
    if record.state() != jobs::JobState::Completed {
        return Err(problem(
            StatusCode::CONFLICT,
            "Job not completed",
            "the document is only available after the job completes".to_owned(),
            "JobNotCompleted",
        ));
    }
    let pages = record.pages_snapshot();
    if pages.is_empty() {
        return Err(problem(
            StatusCode::CONFLICT,
            "No pages",
            "the job completed without pages".to_owned(),
            "NoPages",
        ));
    }

    let bytes = if pages.len() == 1 {
        let data = tokio::fs::read(&pages[0].path).await.map_err(|error| {
            problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to read page",
                error.to_string(),
                "ReadPageFailed",
            )
        })?;
        if data.starts_with(b"%PDF") {
            data
        } else {
            assemble_document(&record, &pages).await?
        }
    } else {
        assemble_document(&record, &pages).await?
    };

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        "application/pdf".parse().expect("static header"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{id}.pdf\"")
            .parse()
            .expect("static header"),
    );
    Ok((StatusCode::OK, headers, Body::from(bytes)).into_response())
}

async fn assemble_document(record: &JobRecord, pages: &[jobs::PageRecord]) -> ApiResult<Vec<u8>> {
    let mut buffers = Vec::with_capacity(pages.len());
    let mut infos = Vec::with_capacity(pages.len());
    for page in pages {
        let bytes = tokio::fs::read(&page.path).await.map_err(|error| {
            problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to read page",
                error.to_string(),
                "ReadPageFailed",
            )
        })?;
        let info = pdf::jpeg_info(&bytes).map_err(|error| {
            problem(
                StatusCode::CONFLICT,
                "Unsupported page for PDF assembly",
                format!("page {} is not a JPEG image: {error}", page.page),
                "UnsupportedPage",
            )
        })?;
        buffers.push(bytes);
        infos.push(info);
    }
    let pdf_pages: Vec<pdf::PdfPage<'_>> = infos
        .iter()
        .zip(&buffers)
        .map(|(info, bytes)| pdf::PdfPage {
            jpeg: bytes,
            width: info.width,
            height: info.height,
            components: info.components,
        })
        .collect();
    pdf::assemble_pdf(&pdf_pages, record.dpi).map_err(|error| {
        problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to assemble PDF",
            error.to_string(),
            "AssemblePdfFailed",
        )
    })
}

async fn events_handler(
    State(state): State<Arc<ApiState>>,
) -> Sse<impl futures_util::Stream<Item = std::result::Result<Event, Infallible>>> {
    let receiver = state.events.subscribe();
    let stream = BroadcastStream::new(receiver).filter_map(|item| async move {
        item.ok()
            .map(|message| Ok(Event::default().event("stepbrother").data(message)))
    });
    Sse::new(stream).keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::http::Request as HttpRequest;
    use tower::ServiceExt;

    async fn get(router: Router, uri: &str, host: &str, auth: Option<&str>) -> Response {
        let mut builder = HttpRequest::builder().uri(uri).header("host", host);
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        router
            .oneshot(builder.body(Body::empty()).expect("request"))
            .await
            .expect("response")
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("localhost"));
        assert!(!is_loopback_host("0.0.0.0"));
        assert!(!is_loopback_host("192.168.0.10"));
    }

    #[tokio::test]
    async fn host_header_is_validated_on_loopback_binds() {
        let router = router(None);

        let evil = get(router.clone(), "/v1/health", "evil.example", None).await;
        assert_eq!(evil.status(), StatusCode::FORBIDDEN);

        let ok = get(router, "/v1/health", "127.0.0.1:7878", None).await;
        assert_eq!(ok.status(), StatusCode::OK);
        let body = to_bytes(ok.into_body(), usize::MAX).await.expect("body");
        let value: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(value["status"], "ok");
    }

    #[tokio::test]
    async fn token_is_required_when_configured() {
        let router = router(Some("s3cret".to_owned()));

        let missing = get(router.clone(), "/v1/jobs", "127.0.0.1", None).await;
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);

        let wrong = get(router.clone(), "/v1/jobs", "127.0.0.1", Some("Bearer nope")).await;
        assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

        let ok = get(router, "/v1/jobs", "127.0.0.1", Some("Bearer s3cret")).await;
        assert_eq!(ok.status(), StatusCode::OK);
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

    const MOCK_STATUS_XML: &str = r#"<scan:ScannerStatus xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm" xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03">
  <pwg:Version>2.63</pwg:Version>
  <pwg:State>Idle</pwg:State>
  <scan:AdfState>ScannerAdfEmpty</scan:AdfState>
</scan:ScannerStatus>"#;

    fn mock_jpeg() -> Vec<u8> {
        // SOI + SOF0 (100x100, 3 components) + padding bytes.
        let mut bytes = vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x08, 8, 0x00, 0x64, 0x00, 0x64, 3,
        ];
        bytes.extend_from_slice(b"mock-page-data");
        bytes
    }

    #[tokio::test]
    async fn scan_job_end_to_end_against_mock_scanner() {
        use axum::{
            http::header as axum_header,
            response::IntoResponse as _,
            routing::{delete, post},
        };
        use std::sync::atomic::AtomicUsize;

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let scanner = Router::new()
            .route(
                "/eSCL/ScannerCapabilities",
                axum::routing::get(|| async { MOCK_CAPABILITIES_XML }),
            )
            .route(
                "/eSCL/ScannerStatus",
                axum::routing::get(|| async { MOCK_STATUS_XML }),
            )
            .route(
                "/eSCL/ScanJobs",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        [(axum_header::LOCATION, "/eSCL/ScanJobs/job-1")],
                    )
                }),
            )
            .route(
                "/eSCL/ScanJobs/job-1/NextDocument",
                axum::routing::get(move || {
                    let hits = Arc::clone(&hits_clone);
                    async move {
                        if hits.fetch_add(1, Ordering::SeqCst) == 0 {
                            (
                                [(axum_header::CONTENT_TYPE, "image/jpeg")],
                                Body::from(mock_jpeg()),
                            )
                                .into_response()
                        } else {
                            StatusCode::NOT_FOUND.into_response()
                        }
                    }
                }),
            )
            .route("/eSCL/ScanJobs/job-1", delete(|| async { StatusCode::OK }));
        let scanner_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("scanner bind");
        let scanner_addr = scanner_listener.local_addr().expect("scanner addr");
        tokio::spawn(async move {
            axum::serve(scanner_listener, scanner)
                .await
                .expect("scanner serve");
        });

        let api_listener = TcpListener::bind("127.0.0.1:0").await.expect("api bind");
        let api_addr = api_listener.local_addr().expect("api addr");
        tokio::spawn(async move {
            axum::serve(api_listener, router(None))
                .await
                .expect("api serve");
        });

        let client = reqwest::Client::new();
        let api_base = format!("http://{api_addr}");

        let health: serde_json::Value = client
            .get(format!("{api_base}/v1/health"))
            .send()
            .await
            .expect("health request")
            .json()
            .await
            .expect("health json");
        assert_eq!(health["status"], "ok");

        let created = client
            .post(format!("{api_base}/v1/scans"))
            .json(&json!({
                "device": format!("http://{scanner_addr}"),
                "source": "platen",
                "resolution_dpi": 200,
                "color_mode": "color",
                "page_size": "a4",
                "output_format": "jpeg",
            }))
            .send()
            .await
            .expect("create scan");
        assert_eq!(created.status(), StatusCode::ACCEPTED);
        let created: serde_json::Value = created.json().await.expect("created json");
        let job_id = created["id"].as_str().expect("job id").to_owned();

        let mut state = String::new();
        for _ in 0..100 {
            let job: serde_json::Value = client
                .get(format!("{api_base}/v1/jobs/{job_id}"))
                .send()
                .await
                .expect("job request")
                .json()
                .await
                .expect("job json");
            state = job["state"].as_str().unwrap_or_default().to_owned();
            if state == "completed" || state == "failed" || state == "cancelled" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(state, "completed");

        let page = client
            .get(format!("{api_base}/v1/jobs/{job_id}/pages/1"))
            .send()
            .await
            .expect("page request");
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(
            page.bytes().await.expect("page bytes").to_vec(),
            mock_jpeg()
        );

        let document = client
            .get(format!("{api_base}/v1/jobs/{job_id}/document.pdf"))
            .send()
            .await
            .expect("document request");
        assert_eq!(document.status(), StatusCode::OK);
        let pdf = document.bytes().await.expect("pdf bytes");
        assert!(pdf.starts_with(b"%PDF-"));

        let missing = client
            .get(format!("{api_base}/v1/jobs/nope"))
            .send()
            .await
            .expect("missing job request");
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }
}
