use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::{
    Client, StatusCode, Url,
    header::{CONTENT_TYPE, LOCATION},
};
use stepbrother_core::{DocumentStream, Result, ScanSettings, ScannerError};

use crate::{Capabilities, ScannerStatus, scan_settings_xml};

/// Async client for the eSCL/AirScan HTTP API.
#[derive(Debug, Clone)]
pub struct EsclClient {
    base_url: Url,
    http: Client,
    retry_delay: Duration,
    max_attempts: u32,
    last_load_duration: Arc<Mutex<Option<Duration>>>,
}

impl EsclClient {
    /// Creates a client for a scanner base URL.
    ///
    /// The URL may point to the device root (`http://host`) or to the eSCL
    /// root (`http://host/eSCL`). Missing paths are normalized to `/eSCL/`.
    pub fn new(base_url: &str) -> Result<Self> {
        let mut base_url = Url::parse(base_url).map_err(|error| {
            ScannerError::InvalidRequest(format!("invalid scanner URL: {error}"))
        })?;
        base_url.set_path(&normalize_path(base_url.path()));
        base_url.set_query(None);
        base_url.set_fragment(None);

        let http = Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(map_request_error)?;

        Ok(Self {
            base_url,
            http,
            retry_delay: Duration::from_secs(2),
            max_attempts: 30,
            last_load_duration: Arc::new(Mutex::new(None)),
        })
    }

    /// Replaces the retry policy used while waiting for the next page.
    pub fn with_retry_policy(mut self, retry_delay: Duration, max_attempts: u32) -> Self {
        self.retry_delay = retry_delay;
        self.max_attempts = max_attempts.max(1);
        self
    }

    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    /// Fetches and parses `ScannerCapabilities`.
    pub async fn capabilities(&self) -> Result<Capabilities> {
        let response = self
            .http
            .get(self.endpoint("ScannerCapabilities")?)
            .send()
            .await
            .map_err(map_request_error)?;
        let response = ensure_success(response).await?;
        let xml = response.text().await.map_err(map_request_error)?;
        Capabilities::parse(&xml)
    }

    /// Fetches and parses `ScannerStatus`.
    pub async fn status(&self) -> Result<ScannerStatus> {
        let response = self
            .http
            .get(self.endpoint("ScannerStatus")?)
            .send()
            .await
            .map_err(map_request_error)?;
        let response = ensure_success(response).await?;
        let xml = response.text().await.map_err(map_request_error)?;
        ScannerStatus::parse(&xml)
    }

    /// Fetches capabilities and creates a scan job.
    pub async fn start_scan(&self, settings: &ScanSettings) -> Result<Url> {
        let capabilities = self.capabilities().await?;
        self.start_scan_with_capabilities(&capabilities, settings)
            .await
    }

    /// Creates a scan job using capabilities that were already fetched.
    pub async fn start_scan_with_capabilities(
        &self,
        capabilities: &Capabilities,
        settings: &ScanSettings,
    ) -> Result<Url> {
        let body = scan_settings_xml(capabilities, settings)?;
        let response = self
            .http
            .post(self.endpoint("ScanJobs")?)
            .header(CONTENT_TYPE, "text/xml; charset=utf-8")
            .body(body)
            .send()
            .await
            .map_err(map_request_error)?;
        let response = ensure_success(response).await?;

        let location = response
            .headers()
            .get(LOCATION)
            .ok_or_else(|| {
                ScannerError::ProtocolError(
                    "eSCL ScanJobs response did not include a Location header".to_owned(),
                )
            })?
            .to_str()
            .map_err(|error| ScannerError::ProtocolError(error.to_string()))?;

        self.base_url
            .join(location)
            .or_else(|_| Url::parse(location))
            .map_err(|error| ScannerError::ProtocolError(format!("invalid eSCL job URL: {error}")))
    }

    /// Fetches the next document of a job.
    ///
    /// `503 Service Unavailable` is retried with a fixed delay. `404 Not
    /// Found` means the batch is complete and returns `Ok(None)`.
    pub async fn next_document(&self, job_url: &Url) -> Result<Option<DocumentStream>> {
        // Some devices (notably Brother) answer 404 prematurely when the
        // next document is requested immediately after the previous page
        // in ADF mode. Wait at least one second (or half the previous
        // load time) between successive loads.
        let previous = *self
            .last_load_duration
            .lock()
            .expect("last load duration lock");
        if let Some(previous) = previous {
            tokio::time::sleep(Duration::from_secs(1).max(previous / 2)).await;
        }
        let started = Instant::now();

        let url = next_document_url(job_url)?;

        for attempt in 0..self.max_attempts {
            let response = self
                .http
                .get(url.clone())
                .send()
                .await
                .map_err(map_request_error)?;
            let status = response.status();

            match status {
                StatusCode::OK => {
                    let content_type = response
                        .headers()
                        .get(CONTENT_TYPE)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or("application/octet-stream")
                        .to_owned();
                    let content_length = response.content_length();
                    let stream = response
                        .bytes_stream()
                        .map(|result| result.map_err(map_request_error));

                    *self
                        .last_load_duration
                        .lock()
                        .expect("last load duration lock") = Some(started.elapsed());

                    return Ok(Some(DocumentStream {
                        content_type,
                        content_length,
                        stream: Box::pin(stream),
                    }));
                }
                StatusCode::NOT_FOUND => return Ok(None),
                StatusCode::SERVICE_UNAVAILABLE if attempt + 1 < self.max_attempts => {
                    tokio::time::sleep(self.retry_delay).await;
                }
                _ => {
                    let body = response.text().await.unwrap_or_default();
                    return Err(map_status(status, &body));
                }
            }
        }

        Err(ScannerError::DeviceWarmingUp)
    }

    /// Cancels a scan job. A missing job is treated as already canceled.
    pub async fn cancel(&self, job_url: &Url) -> Result<()> {
        let response = self
            .http
            .delete(job_url.clone())
            .send()
            .await
            .map_err(map_request_error)?;

        if response.status().is_success() || response.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }

        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        Err(map_status(status, &body))
    }

    fn endpoint(&self, path: &str) -> Result<Url> {
        self.base_url.join(path).map_err(|error| {
            ScannerError::InvalidRequest(format!("invalid eSCL endpoint: {error}"))
        })
    }
}

fn normalize_path(path: &str) -> String {
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        "/eSCL/".to_owned()
    } else {
        format!("{path}/")
    }
}

fn next_document_url(job_url: &Url) -> Result<Url> {
    let mut url = job_url.clone();
    let path = format!("{}/NextDocument", job_url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

async fn ensure_success(response: reqwest::Response) -> Result<reqwest::Response> {
    if response.status().is_success() {
        return Ok(response);
    }

    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let body = body.chars().take(512).collect::<String>();
    Err(map_status(status, &body))
}

fn map_status(status: StatusCode, body: &str) -> ScannerError {
    match status {
        StatusCode::BAD_REQUEST => ScannerError::InvalidRequest(body.to_owned()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ScannerError::AuthenticationRequired,
        StatusCode::CONFLICT => ScannerError::DeviceBusy,
        StatusCode::SERVICE_UNAVAILABLE => ScannerError::DeviceWarmingUp,
        _ => ScannerError::ProtocolError(format!("unexpected eSCL response {status}: {body}")),
    }
}

fn map_request_error(error: reqwest::Error) -> ScannerError {
    if error.is_timeout() {
        ScannerError::Timeout(error.to_string())
    } else if error.is_connect() {
        ScannerError::DeviceOffline
    } else {
        ScannerError::ProtocolError(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use axum::{
        Router,
        body::Body,
        extract::State,
        http::{StatusCode, header},
        response::{IntoResponse, Response},
        routing::{delete, get, post},
    };
    use tokio::net::TcpListener;

    use super::*;
    use stepbrother_core::{ColorMode, ScanSource};

    const CAPABILITIES_XML: &str = r#"<scan:ScannerCapabilities xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03" xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm">
  <pwg:Version>2.63</pwg:Version>
  <pwg:MakeAndModel>Test Scanner</pwg:MakeAndModel>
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

    const STATUS_XML: &str = r#"<scan:ScannerStatus xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm" xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03">
  <pwg:Version>2.63</pwg:Version>
  <pwg:State>Idle</pwg:State>
  <scan:AdfState>ScannerAdfEmpty</scan:AdfState>
</scan:ScannerStatus>"#;

    #[derive(Clone)]
    struct MockState {
        next_calls: Arc<AtomicUsize>,
    }

    async fn capabilities() -> impl IntoResponse {
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/xml")],
            CAPABILITIES_XML,
        )
    }

    async fn status() -> impl IntoResponse {
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/xml")],
            STATUS_XML,
        )
    }

    async fn start_job() -> impl IntoResponse {
        (
            StatusCode::CREATED,
            [(header::LOCATION, "/eSCL/ScanJobs/job-1")],
        )
    }

    async fn next_document(State(state): State<MockState>) -> Response {
        let call = state.next_calls.fetch_add(1, Ordering::SeqCst);
        match call {
            0 => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            1 => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "image/jpeg")],
                Body::from(vec![0xFF, 0xD8, 0xFF, 0xD9]),
            )
                .into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    async fn cancel() -> StatusCode {
        StatusCode::OK
    }

    async fn spawn_mock() -> (String, Arc<AtomicUsize>) {
        let next_calls = Arc::new(AtomicUsize::new(0));
        let state = MockState {
            next_calls: Arc::clone(&next_calls),
        };
        let app = Router::new()
            .route("/eSCL/ScannerCapabilities", get(capabilities))
            .route("/eSCL/ScannerStatus", get(status))
            .route("/eSCL/ScanJobs", post(start_job))
            .route("/eSCL/ScanJobs/job-1/NextDocument", get(next_document))
            .route("/eSCL/ScanJobs/job-1", delete(cancel))
            .with_state(state);

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let address = listener.local_addr().expect("mock address");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve mock");
        });

        (format!("http://{address}"), next_calls)
    }

    fn settings() -> ScanSettings {
        ScanSettings {
            source: ScanSource::Platen,
            resolution_dpi: 200,
            color_mode: ColorMode::Color,
            page_size: "a4".to_owned(),
            output_format: "jpeg".to_owned(),
        }
    }

    #[tokio::test]
    async fn fetches_capabilities_and_status() {
        let (base_url, _) = spawn_mock().await;
        let client = EsclClient::new(&base_url).expect("client");

        let capabilities = client.capabilities().await.expect("capabilities");
        assert_eq!(capabilities.make_and_model, "Test Scanner");
        assert_eq!(capabilities.sources.len(), 1);
        assert_eq!(capabilities.sources[0].resolutions, vec![200]);

        let status = client.status().await.expect("status");
        assert_eq!(status.state, crate::ScannerState::Idle);
    }

    #[tokio::test]
    async fn creates_scan_job_and_returns_location() {
        let (base_url, _) = spawn_mock().await;
        let client = EsclClient::new(&base_url).expect("client");
        let capabilities = client.capabilities().await.expect("capabilities");

        let job_url = client
            .start_scan_with_capabilities(&capabilities, &settings())
            .await
            .expect("job URL");

        assert_eq!(job_url.path(), "/eSCL/ScanJobs/job-1");
        assert_eq!(job_url.host_str(), Some("127.0.0.1"));
    }

    #[tokio::test]
    async fn retries_503_and_streams_until_404() {
        let (base_url, _) = spawn_mock().await;
        let client = EsclClient::new(&base_url)
            .expect("client")
            .with_retry_policy(Duration::from_millis(1), 3);
        let job_url = Url::parse(&format!("{base_url}/eSCL/ScanJobs/job-1")).expect("job URL");

        let mut document = client
            .next_document(&job_url)
            .await
            .expect("next document")
            .expect("document");

        assert_eq!(document.content_type, "image/jpeg");

        let mut bytes = Vec::new();
        while let Some(chunk) = document.stream.next().await {
            bytes.extend_from_slice(&chunk.expect("chunk"));
        }
        assert_eq!(bytes, vec![0xFF, 0xD8, 0xFF, 0xD9]);

        // A subsequent load must wait before asking for the next page
        // (Brother ADF quirk: premature 404 without the delay).
        let waited = Instant::now();
        assert!(client.next_document(&job_url).await.expect("end").is_none());
        assert!(
            waited.elapsed() >= Duration::from_millis(900),
            "next_document should delay between loads"
        );
    }

    #[tokio::test]
    async fn cancels_job() {
        let (base_url, _) = spawn_mock().await;
        let client = EsclClient::new(&base_url).expect("client");
        let job_url = Url::parse(&format!("{base_url}/eSCL/ScanJobs/job-1")).expect("job URL");

        client.cancel(&job_url).await.expect("cancel");
    }
}
