# Status

Last updated: 2026-12-15.

## Current state

- Milestone M0 is implemented on `main`, including the terminal UI
  (`beta/tui-mvp`), passive scanner discovery (`beta/discovery`) and
  scan presets (`beta/presets`), all merged and validated. HEAD is
  `1f0f0e6` plus this bookkeeping commit:
  - `stepbrother-core`: domain model, error taxonomy, streaming types.
  - `stepbrother-escl`: eSCL adapter (capabilities/status parsing, scan
    settings XML, HTTP client with scan jobs, streaming, cancellation)
    and passive mDNS discovery of AirScan scanners (`_uscan`/`_uscans`/
    `_escl` announcements; discovery never contacts a device).
  - `stepbrother-cli`: `doctor`, `discover`, `capabilities`, `status`,
    `scan` (including `--source auto` and `--preset`) and the
    interactive `tui` (ratatui + crossterm) with persisted device URL
    config, a `Ctrl+D` discovery picker, `Ctrl+P` preset cycling, and a
    completion popup that saves captured pages as JPG (single file or
    numbered folder) or one multipage PDF into the default
    `StepBrother` folder inside Documents, or scans another page.
    Document assembly, output naming and config persistence stay in
    this application-layer crate by design, so library consumers can
    define their own schemes.
- Issues #3 (TUI), #4 (discovery) and #5 (presets) were closed when
  their betas were merged.
- No work in progress. The next unit of work starts on a new
  short-lived `beta/<feature>` branch from `main`, with a GitHub issue
  opened first.

## Verification

### Windows (local)

- Commit verified: `1f0f0e6`
  (`feat(cli): add scan presets from the config file`).
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed.
- `cargo test --workspace --all-targets`: passed (63 tests).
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
  - Error paths (offline device, invalid URL, mismatched output
    extension, `--dpi 0`) failed with a clear error and a non-zero exit
    code, without panicking.

### CI (GitHub Actions)

- Run `49568494716` for commit `1f0f0e6`: passed on 2026-12-15.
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
- Not implemented yet: the local HTTP API, the desktop GUI, and
  protocols beyond eSCL.

## Next steps

1. Open an issue and create the next `beta/<feature>` branch from
   `main`. Suggested next: design the local HTTP API (M2) — endpoints,
   job lifecycle ownership and localhost security model — before
   implementing it.
