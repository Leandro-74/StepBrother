# Design report — open source Rust tool for document scanning and scanner control

**Version:** 1.2 (Scope adjustment: Network-only, Windows & Linux)

**Date:** 04/12/2026

**Status:** architecture and product guide

**Audience:** developers, maintainers and integrators

## 1. Executive summary

The proposed tool is an open source application, written in Rust, to discover, control and operate document scanners on the local network. It starts as a replacement for proprietary vendor applications, but its core is not a closed application: it is a **reusable library**, accompanied by a **local API** and ready-made interfaces (CLI and GUI).

The central principle is to separate the **scanning domain** from **vendor protocols**. The application consumes a stable abstraction (`ScannerBackend`) based on streaming, and the concrete adapters implement network protocols such as eSCL/AirScan, WSD/WS-Scan and IPP Scan. This way, other applications can use the same communication structure without reimplementing device control.

Product construction follows an incremental order:

1. **Rust core** with models, job state machine, network discovery, streaming storage and error taxonomy.

2. **eSCL/AirScan adapter** as the first implementation, because it is the most widespread open protocol on network scanners.

3. **CLI** to validate the core on real hardware from the start.

4. **Versioned local HTTP API**, with OpenAPI, local authentication and full document assembly support.

5. **Desktop GUI** consuming the same local API (embedded or client mode), ensuring feature parity.

6. **Additional network adapters** (WSD/WS-Scan and IPP Scan) only after the main path is stable.

The product is local-first: no cloud, no telemetry, no mandatory account and no dependency on external services at runtime.

## 2. Context and problem

Vendor applications are usually closed, platform-specific, centered on a graphical interface and hard to automate. In many cases they:

* require an account, cloud or internet connection;

* do not expose a reusable local API;

* hinder repetitive workflows, integration with other programs and batch operation;

* depend on proprietary drivers or libraries;

* change behavior between versions and models;

* do not document the communication protocol;

* treat the scanner as an accessory of an application, not as a programmable device.

The goal of this tool is to treat the scanner as a **local network resource with a stable contract**. The end user gets a working application; the developer gets a library and an API to integrate scanning into other workflows.

## 3. Goals and non-goals

### 3.1 Goals

* Discover scanners available on the local network (HTTP and HTTPS) across wired and Wi-Fi interfaces.

* Query the device's real capabilities before starting a job.

* Configure source, resolution, color mode, duplex, page size and output format.

* Run simple, batch and multi-page scans via streaming.

* Track progress, cancel jobs and retrieve results without loading entire batches into memory.

* Assemble multi-page documents, allowing pages to be reviewed, reordered, deleted and rotated.

* Save as PDF, JPEG, PNG or TIFF, preserving as much as possible the original bytes produced by the scanner.

* Provide a versioned local HTTP API with OpenAPI documentation.

* Provide a Rust library with an async API and no GUI dependency.

* Work offline (local LAN only) and without telemetry.

* Be cross-platform: **Windows and Linux**.

* Allow isolated, testable protocol adapters.

* Have a portable installation on Windows, without administrator privileges.

### 3.2 Non-goals

* **USB protocols (SANE/WIA/etc.) and local drivers:** the scope is strictly focused on scanners reachable over the network (TCP/IP).

* **macOS support:** the project focuses exclusively on Windows and Linux.

* OCR, document classification, field extraction, proprietary quality-analysis heuristics or archive management. These responsibilities belong to consuming applications.

* Printing. The focus is scanning; printing functions may exist only as device diagnostics, if they are part of the same protocol.

* Digital signing, certification or stamping of documents.

* Cloud synchronization, user accounts or remote collaboration.

* Bypassing authentication, TLS pinning or technical protections of vendor applications.

* Replacing operating system print drivers.

* Being a multi-user network service. The API is local by default; LAN exposure is optional and controlled.

## 4. Personas and use cases

### 4.1 Personas

* **End user:** wants to scan documents over the network with a few clicks, review pages and save a PDF.

* **Integrator developer:** wants to call a Rust library or a local API to scan without knowing the scanner protocol.

* **Automation/script:** wants to run batch scans with fixed settings from a CLI or a service.

* **Support/diagnostics:** needs to identify model, capabilities, status and communication errors on the network.

### 4.2 Main use cases

1. Discover scanners on the local network and choose a device.

2. Scan a single page on the glass (flatbed) and save it as PDF.

3. Scan a batch from the feeder (ADF), including front and back.

4. Scan page by page, appending each page to a document being assembled.

5. Review thumbnails, reorder, rotate and delete pages before saving.

6. Repeat a scan with a saved preset.

7. Integrate scanning into another program via HTTP API.

8. Run a batch job from the CLI, without a graphical interface.

9. Diagnose why a scanner does not appear on the network (e.g. routing between Wi-Fi/cable, firewall) or why a job failed.

## 5. Functional requirements

### 5.1 Device discovery

* Automatic discovery via mDNS/DNS-SD, including `_uscan._tcp` (HTTP) and `_uscans._tcp` (HTTPS) used by eSCL/AirScan.

* Discovery via SSDP/WSD, when applicable.

* Manual addition by IP address, hostname or URI (essential for networks where mDNS multicast does not cross between Wi-Fi and Ethernet).

* Listing with friendly name, model, manufacturer, IP address/URI, TLS policy and status.

* Manual and periodic refresh of the list.

* Cache of known devices, with the ability to remove entries.

* Clear diagnostics when automatic discovery does not work (e.g. Windows/Linux firewall, Wi-Fi client isolation/AP isolation).

### 5.2 Device capabilities

Before starting a job, the tool must query and normalize:

* available sources: flatbed, ADF simplex, ADF duplex;

* supported resolutions;

* color modes: color, grayscale, black and white;

* page sizes and scan areas;

* supported output formats;

* maximum number of pages per job, when reported;

* compression and quality options;

* optional **device-native** features, such as blank page detection, skew correction or edge removal (enabled only if announced by the scanner).

Capabilities must be exposed in a stable internal model, but the raw protocol payload must be preserved for diagnostics.

### 5.3 Scan settings

* Source: flatbed, ADF, ADF duplex.

* Resolution: validated against the capabilities.

* Color mode.

* Page size and orientation.

* Output format.

* Compression/quality, when supported.

* Brightness, contrast and saturation only if the device offers real support.

* Named presets, with default values per device.

Invalid settings must fail before the job starts, with a clear message.

### 5.4 Job lifecycle

States:

```
queued -> preparing -> scanning -> processing -> completed
                    \-> canceling -> canceled
                    \-> failed
completed -> expired (after retention policy)
```

Requirements:

* Create a job with explicit settings.

* Queue per device; avoid two simultaneous jobs on the same device.

* Report progress: current page, completed pages, phase.

* Allow cancellation when the protocol supports it.

* Allow polling and real-time events (SSE).

* Apply per-phase timeout and total timeout.

* Retry only when the failure is transient (e.g. HTTP `503` during warm-up or page transition in the ADF).

* Idempotency key to avoid duplicate jobs on repeated calls.

* Automatic cleanup of old jobs and artifacts.

### 5.5 Document assembly

* A job can produce one or several pages (artifacts).

* The core and the API must expose document assembly sessions (`Document`), allowing pages from different jobs to be appended.

* Reorder, rotate (90°, 180°, 270°), delete and restore pages.

* Generate and serve thumbnails on demand for preview.

* Show blank page warnings only when the scanner/protocol itself reports that condition (no heavy image processing in the core).

* Save the final document as a multi-page PDF or export individual pages.

* Avoid unnecessary re-encoding: when the scanner delivers PDF, preserve the pages; when it delivers an image, embed the image losslessly, if the format allows.

### 5.6 Output and storage

* Initial formats: PDF, JPEG and PNG. TIFF may come in as an extension.

* Safe file names, with invalid characters handled (compatible with NTFS on Windows and ext4/btrfs on Linux).

* Atomic writes: write to a temporary file via streaming and rename at the end.

* SHA-256 checksum computed during the write stream of each artifact.

* Configurable working directory.

* Cleanup of temporary files after confirmed download or expiration.

* Configurable retention policy.

* No document must be deleted silently before the user or consumer confirms receipt or reaches the configured TTL.

### 5.7 Device status and diagnostics

* Online/offline and network latency.

* Idle, busy, warming up or in error.

* Reported physical states: cover open, out of paper, paper jam, ADF empty.

* Firmware/model version, when available.

* Protocol diagnostics: endpoint used, TLS/certificate status, raw capabilities, last error.

### 5.8 Presets

* Named sets of settings.

* Global and per-device presets.

* Validation against current capabilities.

* Import/export in JSON or TOML.

### 5.9 CLI

Suggested commands:

```
stepbrother list
stepbrother add <uri-or-ip>               # manual addition when mDNS is blocked
stepbrother trust <device>                # inspects and trusts the TLS certificate (TOFU)
stepbrother capabilities <device>
stepbrother scan --device <id> --source adf --duplex --dpi 300 --format pdf --out file.pdf
stepbrother jobs
stepbrother job <id>
stepbrother cancel <id>
stepbrother serve
stepbrother doctor
```

Status: `doctor`, `capabilities`, `status`, `scan`, `discover` (passive mDNS browsing; no device is contacted) and an interactive terminal UI (`tui`, ratatui + crossterm, with a `Ctrl+D` discovery picker) are implemented (with `--device <url>` where applicable); the remaining commands are planned.

The CLI must be useful both for manual use and for scripts and automations, with support for JSON output (`--json`).

### 5.10 Local HTTP API

* Versioned REST/JSON API (`/v1`).

* OpenAPI generated from the code.

* Authentication via a local token stored with permissions restricted to the current user.

* Bind to `127.0.0.1` by default.

* Optional LAN exposure with pairing, expiring token and TLS.

* SSE for progress events (compatible with clients authenticated via `fetch` streaming or ephemeral ticket).

* Artifact download via streaming.

* Standardized error format (RFC 9457).

* Request size and concurrency limits.

### 5.11 Rust library

* Async API, independent of GUI and HTTP server.

* Public traits for backends, discovery, storage and events.

* Feature flags for network adapters.

* No mandatory dependency on an interface-specific runtime.

* Documentation with examples and contract tests.

### 5.12 Desktop GUI

* Consumes the local API (embedded or connected to a local instance), ensuring that every interface feature also exists in the API.

* Scanner discovery and selection, manual addition by IP and a simple flow to trust self-signed certificates (TOFU).

* Settings in a simple panel, with presets.

* First-page preview.

* Scanning with progress and cancellation.

* Page assembly with thumbnails.

* Save/export.

* Accessible diagnostics and logs.

* Interface in Portuguese and English, with the possibility of other locales.

* Accessibility: keyboard navigation, contrast and clear text.

## 6. Non-functional requirements

### 6.1 Performance

* First page in time compatible with the device and the chosen resolution.

* Support for large ADF batches without loading all pages into memory.

* End-to-end streaming: from the scanner (over the network) to disk and from disk to the API/client.

* Predictable memory usage at 300 and 600 dpi.

### 6.2 Reliability

* Recovery after process crash: incomplete jobs found at startup must be marked as `failed` (or `interrupted`), never as completed.

* Partial files must be removed or marked as invalid.

* Cancellation must not leave the device stuck.

* Timeouts and retries must be explicit.

### 6.3 Security and privacy

* No telemetry, analytics or cloud upload.

* No mandatory account.

* Local API by default, with a token.

* LAN exposure only by explicit decision.

* **TLS policy for scanners:** TLS validation active by default. For scanners with self-signed certificates (`_uscans._tcp`), adopt **TOFU (Trust On First Use)** with SHA-256 fingerprint pinning per device after user confirmation; never disable TLS validation globally.

* Logs without document content, credentials or full personal paths.

* Temporary files and the token file with permissions restricted to the current user (ACL on Windows and `0600` on Linux).

* Artifact cleanup according to policy.

* Audited dependencies (`cargo audit`) and versioned lockfile.

### 6.4 Portability

* **Windows 10/11 and Linux** (x86_64 and ARM64).

* Portable builds on Windows (single executable without a mandatory installer).

* No administrator privileges required to operate.

* Documentation of firewall rules (Windows Defender Firewall and `ufw`/`firewalld` on Linux) for mDNS and network discovery.

### 6.5 Maintainability

* Lean Rust workspace at the start, growing to new crates only when there is a real boundary.

* Typed errors, no `unwrap`/`expect` in production paths.

* Unit, integration and contract tests.

* Semantic versioning.

* Changelog and compatibility documentation.

### 6.6 Licensing

* Permissive license, preferably dual `MIT OR Apache-2.0` (Rust ecosystem standard).

* Dependency license verification.

## 7. Proposed architecture

### 7.1 Overview

```
┌─────────────────────────────────────────────────────────────┐
│                         Interfaces                          │
│  CLI (core or API)     GUI desktop (via API)   Integrators  │
└───────────────┬──────────────────┬─────────────────┬────────┘
                │                  ▼                 ▼
                │       ┌───────────────────────────────┐
                │       │        Local HTTP API         │
                │       └──────────────┬────────────────┘
                ▼                      ▼
┌─────────────────────────────────────────────────────────────┐
│                       Core (Rust)                           │
│  DeviceRegistry  JobManager  DocumentSession  Presets       │
│  Capabilities    Errors      Events           Storage       │
└───────────────┬─────────────────────────────────────────────┘
                │
                ▼
┌─────────────────────────────────────────────────────────────┐
│                   Backend abstraction                       │
│  ScannerBackend  Discovery  ArtifactStore                   │
└───────┬──────────────────────┬──────────────────────┬───────┘
        ▼                      ▼                      ▼
   eSCL/AirScan            WSD/WS-Scan             IPP Scan
        │                      │                      │
        ▼                      ▼                      ▼
┌─────────────────────────────────────────────────────────────┐
│                   Network scanners (LAN)                    │
└─────────────────────────────────────────────────────────────┘
```

### 7.2 Crate organization (Evolving)

Since the project is network-focused and does not require native OS driver bindings (SANE/WIA), the workspace stays light and 100% pure Rust:

**Initial phase (M0–M2):**

```
crates/
├── stepbrother-core/  # models, traits, state machine, errors, storage, discovery
├── stepbrother-escl/  # eSCL/AirScan adapter + mock server for tests
├── stepbrother-api/   # HTTP server (axum), OpenAPI, authentication, SSE
└── stepbrother-cli/   # CLI (validates the core and the API)
```

**Planned expansion (M3+):**

```
crates/
├── stepbrother-gui/   # Windows/Linux desktop application (M3)
├── stepbrother-wsd/   # WSD/WS-Scan adapter (M4)
└── stepbrother-ipp/   # IPP Scan adapter (M4)
```

Dependency rules:

* `stepbrother-core` does not depend on HTTP, GUI or CLI.

* Adapters depend on `stepbrother-core` and on their own protocol libraries.

* `stepbrother-api` and `stepbrother-cli` depend on the core.

* `stepbrother-gui` consumes the local API.

* The core knows no vendor details.

### 7.3 Main traits (Streaming-based)

The backend contract reflects the real flow of protocols such as eSCL (sequential page consumption via streaming):

```rust
use std::pin::Pin;
use bytes::Bytes;
use futures_core::Stream;

pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, ScannerError>> + Send>>;

pub struct DocumentStream {
    pub content_type: String,
    pub content_length: Option<u64>,
    pub stream: ByteStream,
}

#[async_trait]
pub trait ScannerBackend: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;

    async fn capabilities(&self) -> Result<Capabilities, ScannerError>;
    async fn start_scan(&self, request: ScanRequest) -> Result<JobId, ScannerError>;
    async fn job_status(&self, id: &JobId) -> Result<JobStatus, ScannerError>;

    /// Fetches the next page/document of the job as a stream.
    /// Returns `Ok(None)` when there are no more pages (e.g. HTTP 404 in eSCL).
    async fn next_document(&self, id: &JobId) -> Result<Option<DocumentStream>, ScannerError>;

    async fn cancel(&self, id: &JobId) -> Result<(), ScannerError>;
}

#[async_trait]
pub trait Discovery: Send + Sync {
    async fn discover(&self) -> Result<Vec<DiscoveredDevice>, ScannerError>;
}
```

The `JobManager` in the core consumes `next_document` in a loop until it receives `Ok(None)`, writing each page directly to the `ArtifactStore` on disk, computing the SHA-256 in real time and emitting progress events.

### 7.4 State machine

* `JobManager` keeps the authoritative state.

* Each device has a queue and a concurrency limit of 1.

* Events are published on an internal bus (`tokio::sync::broadcast`).

* Cancellation uses `CancellationToken`.

* State persistence makes it possible to detect and clean up interrupted jobs after a restart.

### 7.5 Domain model

Main entities:

* `Device`: identity, name, model, IP address/URI, backend, TLS policy (trusted fingerprint).

* `Capabilities`: sources, resolutions, color modes, sizes, formats, limits.

* `ScanRequest`: device, settings, session metadata.

* `Job`: id, state, progress, timestamps, error.

* `Artifact`: id, on-disk path, MIME type, size, SHA-256 checksum, page count.

* `Page`: reference to an artifact, page index, rotation (0/90/180/270), metadata.

* `Document`: assembly session with an ordered collection of `Page`.

* `Preset`: name, settings, scope.

### 7.6 Storage

For the MVP, file storage with JSON metadata is enough. For history, presets and robust recovery, SQLite can be adopted later.

Suggested layout (using the system default directories via the `directories` crate: `%LOCALAPPDATA%` on Windows and `~/.local/share` on Linux):

```
<data-dir>/
├── config.toml
├── auth.token             # restricted to the current user
├── devices.json           # includes manual devices and TLS fingerprints (TOFU)
├── presets.json
├── jobs/
│   └── <job-id>/
│       ├── job.json
│       └── artifacts/
├── documents/
│   └── <doc-id>/
│       └── document.json
└── temp/
```

### 7.7 Errors

Taxonomy differentiating protocol failures from recoverable physical conditions:

```
DiscoveryError
UnsupportedCapability
InvalidRequest
DeviceBusy
DeviceOffline
DeviceWarmingUp          # retryable
PaperJam                 # user action required
AdfEmpty                 # user action required
CoverOpen                # user action required
TlsUntrustedCertificate  # requires TOFU confirmation (includes fingerprint)
AuthenticationRequired
ProtocolError
Timeout
Canceled
StorageError
InternalError
```

Each error must report:

* stable code;

* clear message for the user;

* technical message;

* whether it is retryable (`retryable: bool`);

* device/job context, without sensitive data.

## 8. Local API contract

### 8.1 Minimum endpoints

```
# Health and events
GET    /v1/health
GET    /v1/events

# Devices
GET    /v1/devices
POST   /v1/devices                     # manual addition by IP/URI
GET    /v1/devices/{id}
POST   /v1/devices/{id}/trust          # confirm the TLS fingerprint (TOFU)
GET    /v1/devices/{id}/capabilities

# Jobs and artifacts
POST   /v1/devices/{id}/jobs
GET    /v1/jobs
GET    /v1/jobs/{id}
POST   /v1/jobs/{id}/cancel
GET    /v1/jobs/{id}/artifacts
GET    /v1/artifacts/{id}              # streaming download
GET    /v1/artifacts/{id}/thumbnail    # thumbnail on demand
DELETE /v1/artifacts/{id}

# Document assembly
POST   /v1/documents
GET    /v1/documents/{id}
POST   /v1/documents/{id}/pages        # append pages from an artifact/job
PATCH  /v1/documents/{id}/pages        # reorder, rotate or delete pages
POST   /v1/documents/{id}/export       # generate the final PDF as a stream
DELETE /v1/documents/{id}

# Presets
GET    /v1/presets
POST   /v1/presets
```

Status: an MVP subset is implemented in the `stepbrother-api` crate (`serve` subcommand): `GET /v1/health`, `GET /v1/discover`, `GET /v1/devices/capabilities`, `GET /v1/devices/status`, `POST /v1/scans`, `GET /v1/jobs`, `GET /v1/jobs/{id}`, `POST /v1/jobs/{id}/cancel`, `GET /v1/jobs/{id}/pages/{page}`, `GET /v1/jobs/{id}/document.pdf` and `GET /v1/events` (SSE). Devices are addressed by URL per request (no registry yet). The server binds to loopback by default, optionally requires a bearer token, and validates the `Host` header on loopback binds. Device registry and TLS trust (TOFU), HTTPS serving, document CRUD, thumbnails and published OpenAPI remain planned.

### 8.2 Job creation example

```http
POST /v1/devices/scanner-01/jobs
Authorization: Bearer <token>
Content-Type: application/json
Idempotency-Key: 7f4c2a1e-...

{
  "source": "adf_duplex",
  "resolution_dpi": 300,
  "color_mode": "color",
  "page_size": "a4",
  "output_format": "pdf",
  "metadata": {
    "consumer": "example",
    "session_id": "session-123"
  }
}
```

Response:

```json
{
  "id": "job_01J...",
  "device_id": "scanner-01",
  "state": "queued",
  "created_at": "2026-12-04T15:00:00Z"
}
```

### 8.3 Events (SSE)

`GET /v1/events` returns Server-Sent Events:

```
event: job.progress
data: {"job_id":"job_01J...","state":"scanning","pages_completed":2}

event: job.completed
data: {"job_id":"job_01J...","artifacts":[{"id":"art_01J...","pages":5}]}
```

**SSE authentication note:** Because the native `EventSource` API of browsers/webviews does not allow custom headers (`Authorization: Bearer`), webview-based clients (such as Tauri) must consume `GET /v1/events` using `fetch` with `ReadableStream` reading (supports `Authorization` natively) or request a one-time ephemeral ticket via `POST /v1/events/ticket`.

### 8.4 Authentication and exposure

* **Local use (`127.0.0.1`):** static token generated on first use and saved to `<data-dir>/auth.token` with permissions restricted to the user, allowing simple integration with the CLI and local scripts.

* **LAN exposure:** explicit opt-in, requiring TLS and scoped, expiring tokens generated by a pairing flow.

* **Browser protection:** restricted CORS (never `*` by default) and validation of `Host`/`Origin` headers against DNS rebinding attacks.

* Rate and request size limits.

* No credentials in URLs.

### 8.5 Error format

Use Problem Details (RFC 9457):

```json
{
  "type": "https://scanner.local/errors/paper-jam",
  "title": "Paper jam",
  "status": 409,
  "detail": "The automatic feeder reported a paper jam on page 3.",
  "code": "PaperJam",
  "retryable": false
}
```

### 8.6 Versioning

* `/v1` prefix in the path.

* New optional fields within the same version.

* Breaking changes require `/v2`.

* OpenAPI published with the release.

## 9. Protocol strategy

### 9.1 Priority order

1. **eSCL/AirScan** — HTTP/HTTPS + XML, discovery via mDNS (`_uscan._tcp` and `_uscans._tcp`), widely supported by network scanners and multifunction devices. First adapter.

2. **WSD/WS-Scan** — relevant in the Windows ecosystem for network multifunction printers; second adapter.

3. **IPP Scan** — PWG standard over IPP/IPPS; useful for newer devices.

4. **Vendor-specific adapters** — only when there is no viable standard path.

### 9.2 eSCL/AirScan

Typical flow:

1. Discover `_uscan._tcp` and `_uscans._tcp` via mDNS (or use a URI added manually via `stepbrother add`).

2. If HTTPS with a self-signed certificate, check the trusted fingerprint (TOFU) or return `TlsUntrustedCertificate`.

3. Query `GET /eSCL/ScannerCapabilities`.

4. Create a job via `POST /eSCL/ScanJobs` with validated XML; obtain the job URI from the `Location` header.

5. Consume pages in a loop via `GET {job_uri}/NextDocument`:

   * `200 OK`: stream the bytes to the `ArtifactStore`.

   * `503 Service Unavailable`: wait for a short backoff and retry (scanner warming up or pulling the next sheet).

   * `404 Not Found`: end of the batch.

6. On cancellation, send `DELETE {job_uri}`.

### 9.3 WSD/WS-Scan

* SOAP over HTTP.

* Discovery via WS-Discovery (UDP multicast) and more bureaucratic metadata.

* Useful for network devices that do not expose eSCL.

* Isolated in its own crate/feature flag.

### 9.4 Proprietary adapters

If a network device does not offer a standard protocol:

* check the vendor's official SDK or documentation first;

* isolate the adapter in a separate crate;

* do not publish proprietary details in the main repository;

* do not bypass authentication, TLS pinning or technical protections;

* document that the adapter may break with firmware/app updates.

## 10. User experience

### 10.1 First use

1. Open the tool.

2. Discover scanners automatically on the network (or add the IP manually if the router isolates multicast traffic between Wi-Fi and cable).

3. Select a device (and approve the TLS certificate via TOFU, if applicable).

4. Query capabilities.

5. Run a test scan.

6. Save a default preset.

### 10.2 Daily flow and ADF

1. Select the scanner and the preset.

2. Choose the source (glass or ADF simplex/duplex) and settings.

3. Start scanning and follow progress page by page.

4. Review thumbnails, append new pages, reorder, rotate or delete.

5. Save as PDF or export individual pages.

### 10.3 Error handling

* **Scanner offline / mDNS failure:** offer reconnection, network diagnostics (`stepbrother doctor`) and manual addition by IP.

* **Paper jam / empty ADF / cover open:** show specific instruction based on the error taxonomy and allow resuming.

* **Self-signed certificate:** show the device fingerprint and an explicit trust button.

* **Timeout:** allow retrying without duplicating the job (`Idempotency-Key`).

* **Cancellation:** confirm that the device is free.

## 11. Testing and quality

### 11.1 Unit tests

* XML/JSON parsers and capability normalization.

* Settings validation and state machine.

* Retention policy, file name sanitization and error taxonomy.

### 11.2 Integration tests

* eSCL mock server (simulating `_uscan`, `_uscans` with a self-signed TLS certificate, transient `503`, end-of-batch `404`, multi-page streaming and cancellation).

* Recovery after restart with incomplete jobs.

* Per-device concurrency (queueing).

### 11.3 Contract tests and fuzzing

* OpenAPI validated in CI.

* Fuzzing of XML/JSON parsers, HTTP headers and path sanitization.

### 11.4 CI

* `cargo fmt --check`

* `cargo clippy -- -D warnings`

* `cargo test`

* `cargo audit`

* Automated build and tests on **Windows and Linux**.

## 12. Suggested roadmap

### M0 — Research and proof of concept (Immediate start guide)

* Create a minimal workspace (`stepbrother-core`, `stepbrother-escl`, `stepbrother-cli`).

* Validate eSCL/AirScan on the network printer (testing mDNS discovery and direct IP connection between Wi-Fi and cable, both HTTP and HTTPS/TOFU).

* Query `ScannerCapabilities` and document the real XML returned by the device.

* Scan one page via streaming and save it as PDF/JPEG.

**Exit criterion:** one real page scanned via streaming from the command line.

**Status:** the workspace, the capabilities query and the streaming scan from the CLI are implemented; mDNS discovery and HTTPS/TOFU remain planned.

### M1 — Core and CLI

* Models, streaming traits, error taxonomy and state machine.

* `JobManager` with per-device queue and atomic writes with SHA-256.

* CLI to list, add by IP, trust a certificate, query capabilities, scan (flatbed and ADF) and cancel.

**Exit criterion:** flatbed and multi-page ADF flow working from the CLI with tests against the eSCL mock.

### M2 — Local API

* HTTP server (`axum`), authentication via `auth.token`, OpenAPI and RFC 9457.

* Endpoints for devices, jobs, artifacts (streaming) and document assembly.

* Progress SSE.

**Exit criterion:** an external consumer completes a job and assembles a PDF through the API.

### M3 — GUI MVP

* Desktop application (Windows and Linux) consuming the local API.

* Discovery, manual addition by IP, TOFU approval, settings, progress, thumbnails and page assembly.

**Exit criterion:** daily use without the CLI.

### M4 — Additional network protocols and hardening

* WSD/WS-Scan and IPP Scan, according to compatibility needs.

* Load tests, fuzzing and packaging for **Windows** (portable ZIP) and **Linux** (AppImage/`.deb`/binary).

**Exit criterion:** public beta release and documented compatibility matrix.

## 13. Risks and mitigations

| Risk | Impact | Mitigation |
| --- | --- | --- |
| mDNS multicast blocked between Wi-Fi and Ethernet | High | Native support for manual addition by IP (`stepbrother add`) + persistent cache + diagnostics in `stepbrother doctor`. |
| Network protocol fragmentation | High | Start with eSCL; isolated adapters; compatibility matrix. |
| Self-signed certificates on the network | High | Support for `_uscans._tcp` with TOFU policy and local pinning per device. |
| Large files in ADF | Medium | End-to-end streaming in the trait and the API; atomic writes. |
| Local API accidentally exposed | High | Loopback by default; local token; explicit opt-in with TLS for LAN. |
| Scope growing into document management | Medium | Explicit non-goals; integration via API. |

## 14. Open decisions to settle before M2/M3

1. **API framework (M2):** `axum` (recommended for its direct integration with `tokio`/`tower`/`utoipa`).

2. **GUI framework (M3):** Tauri, Slint or egui.

3. **Post-MVP persistence:** keep JSON files or migrate metadata to SQLite.

4. **Extra formats:** TIFF/WebP support after PDF/JPEG/PNG.

## 15. Appendix — library usage example (Streaming)

```rust
use futures_util::StreamExt;
use stepbrother_core::{ColorMode, ScanRequest, ScanSource, ScannerBackend};
use stepbrother_escl::EsclBackend;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let backend = EsclBackend::from_uri("http://192.0.2.50/eSCL")?;

    let capabilities = backend.capabilities().await?;
    println!("sources: {:?}", capabilities.sources);

    let job_id = backend
        .start_scan(ScanRequest {
            source: ScanSource::AdfDuplex,
            resolution_dpi: 300,
            color_mode: ColorMode::Color,
            page_size: "a4".into(),
            output_format: "pdf".into(),
        })
        .await?;

    let mut page_num = 1;
    while let Some(mut doc) = backend.next_document(&job_id).await? {
        let mut file = File::create(format!("page_{page_num}.pdf")).await?;
        while let Some(chunk) = doc.stream.next().await {
            file.write_all(&chunk?).await?;
        }
        file.flush().await?;
        page_num += 1;
    }

    Ok(())
}
```

## 16. Appendix — glossary

* **ADF:** automatic document feeder.

* **Duplex:** front and back scanning.

* **eSCL/AirScan:** HTTP/HTTPS + XML protocol for network scanners.

* **TOFU:** *Trust On First Use* — trust model in which the fingerprint of a self-signed certificate is approved by the user on first contact and pinned locally.

* **WSD/WS-Scan:** Web Services on Devices, a network standard of the Windows ecosystem.

* **IPP Scan:** network scanning extension of the IPP protocol.

* **Job:** scan job.

* **Artifact:** raw file produced by a job.

* **Document:** assembly session composed of ordered pages from one or more artifacts.

* **Preset:** named set of settings.