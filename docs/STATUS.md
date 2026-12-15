# Status

Last updated: 2026-12-15.

## Current state

- Milestone M0 is implemented on `main`, including the terminal UI
  (`beta/tui-mvp`), passive scanner discovery (`beta/discovery`), scan
  presets (`beta/presets`) and the local HTTP API (`beta/api`), all
  merged and validated. HEAD is `6da7124` plus this bookkeeping
  commit:
  - `stepbrother-core`: domain model, error taxonomy, streaming types.
  - `stepbrother-escl`: eSCL adapter (capabilities/status parsing, scan
    settings XML, HTTP client with scan jobs, streaming, cancellation)
    and passive mDNS discovery of AirScan scanners (`_uscan`/`_uscans`/
    `_escl` announcements; discovery never contacts a device).
  - `stepbrother-api`: local HTTP API served by `stepbrother serve`
    (loopback by default, optional bearer token, loopback Host
    validation): health, discover, capabilities, status, asynchronous
    scan jobs with page downloads, assembled-PDF download, job
    cancellation and an SSE event stream. Devices are addressed by
    URL per request (no registry yet). The shared PDF assembly module
    also lives in this application-layer crate.
  - `stepbrother-cli`: `doctor`, `discover`, `capabilities`, `status`,
    `scan` (including `--source auto` and `--preset`), `serve` and the
    interactive `tui` (ratatui + crossterm) with persisted device URL
    config, a `Ctrl+D` discovery picker, `Ctrl+P` preset cycling, and
    a completion popup that saves captured pages as JPG (single file
    or numbered folder) or one multipage PDF into the default
    `StepBrother` folder inside Documents, or scans another page.
    Document assembly, output naming and config persistence stay in
    the application-layer crates by design, so library consumers can
    define their own schemes. The project logo (`assets/logo.png`)
    tops both READMEs and is embedded as the Windows executable icon.
- Issues #3 (TUI), #4 (discovery), #5 (presets) and #6 (API) were
  closed when their betas were merged.
- Release `v0.1.1` is prepared from this commit (see `CHANGELOG.md`
  and the tag-triggered release workflow). `v0.1.0` was published
  earlier on 2026-12-15.
- No work in progress. The next unit of work starts on a new
  short-lived `beta/<feature>` branch from `main`, with a GitHub issue
  opened first.

## Verification

### Windows (local)

- Commit verified: `6da7124`
  (`build(cli): embed logo as executable icon`).
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed.
- `cargo test --workspace --all-targets`: passed (68 tests).
- Manual checks against real eSCL scanners on the local network:
  - `doctor`, `capabilities` and `status` returned parsed device data.
  - Platen and ADF scans saved valid JPEG pages; `--source auto`
    selected the ADF with paper loaded (2 sheets scanned as 2 pages)
    and the platen when the ADF was empty.
  - Interactive TUI run confirmed in a real terminal: connect persists
    the device URL config file, AltGr characters type correctly, the
    completion popup saved scans as PDF and as a numbered JPG folder,
    "scan another page" accumulated pages, and Esc exited cleanly.
  - `discover --timeout 10` passively listed 7 AirScan advertisers on
    the current LAN (including the test scanner) without contacting
    any device; the TUI `Ctrl+D` picker filled the device field from a
    discovery result without connecting.
  - A temporary preset in a backed-up config file drove a full
    `scan --preset` blank-page scan (device and output from the
    preset), and the TUI `Ctrl+P` application of a preset to the form
    was confirmed in a real terminal.
  - `serve` was exercised over HTTP: health, discover (7 devices),
    capabilities and status, a platen scan job
    (`queued` → `completed`, page and assembled PDF downloads), job
    cancellation (`running` → `cancelled`), and a forged `Host` header
    rejected with 403.
  - The embedded Windows icon was extracted from the built executable
    and confirmed present.
  - Error paths (offline device, invalid URL, mismatched output
    extension, `--dpi 0`) failed with a clear error and a non-zero exit
    code, without panicking.

### CI (GitHub Actions)

- Run `49572803167` for commit `6da7124`: passed on 2026-12-15.
- `Test (ubuntu-latest)`: passed (fmt, Clippy, tests).
- `Test (windows-latest)`: passed (fmt, Clippy, tests).
- `Security audit`: passed (`cargo audit`, Ubuntu only).

### Linux (local)

- Not verified on a local Linux machine. Linux coverage is the CI
  `ubuntu-latest` job above.

## Known issues

- eSCL device quirks (strict `ScanSettings` wire format, Brother ADF
  `NextDocument` timing, empty-ADF behavior) are recorded in
  `docs/PITFALLS.md`.
- mDNS discovery only sees advertisers on the same network segment;
  announcements do not cross VLANs/subnets.
- API deferred items: device registry with stable IDs, HTTPS serving
  and TLS trust (TOFU), token file/pairing flow, documents CRUD,
  thumbnails and published OpenAPI. Job records and page files are
  in-memory/temporary until the server stops.

## Next steps

1. Open an issue and create the next `beta/<feature>` branch from
   `main`. Suggested order: device registry + HTTPS/TOFU for the API,
   or the WSD protocol adapter for broader device coverage.
