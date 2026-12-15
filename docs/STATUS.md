# Status

Last updated: 2026-12-15.

## Current state

- Milestone M0 is implemented on `main`, including the terminal UI from
  the merged `beta/tui-mvp` branch (HEAD `e23a3c8`):
  - `stepbrother-core`: domain model, error taxonomy, streaming types.
  - `stepbrother-escl`: eSCL adapter (capabilities/status parsing, scan
    settings XML, HTTP client with scan jobs, streaming, cancellation).
  - `stepbrother-cli`: `doctor`, `capabilities`, `status`, `scan`
    (including `--source auto`) and the interactive `tui` (ratatui +
    crossterm) with persisted device URL config, a completion popup that
    saves captured pages as JPG (single file or numbered folder) or one
    multipage PDF into the default `StepBrother` folder inside
    Documents, or scans another page.
- Issue #3 was closed when the beta was merged.
- No work in progress. The next unit of work starts on a new
  short-lived `beta/<feature>` branch from `main`, with a GitHub issue
  opened first.

## Verification

### Windows (local)

- Commit verified: `e23a3c8`
  (`fix(escl): emit compact scan settings xml`).
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed.
- `cargo test --workspace --all-targets`: passed (49 tests).
- Manual checks against a real eSCL scanner on the local network:
  - `doctor`, `capabilities` and `status` returned parsed device data.
  - Platen and ADF scans saved valid JPEG pages; `--source auto`
    selected the ADF with paper loaded (2 sheets scanned as 2 pages)
    and the platen when the ADF was empty.
  - Interactive TUI run confirmed in a real terminal: connect persists
    the device URL config file, AltGr characters type correctly, the
    completion popup saved scans as PDF and as a numbered JPG folder,
    "scan another page" accumulated pages, and Esc exited cleanly.
  - Error paths (offline device, invalid URL, mismatched output
    extension, `--dpi 0`) failed with a clear error and a non-zero exit
    code, without panicking.

### CI (GitHub Actions)

- Run `49561612877` for commit `e23a3c8`: passed on 2026-12-15.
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
- Not implemented yet: scanner discovery (mDNS), presets, the local
  HTTP API, the desktop GUI, and protocols beyond eSCL.

## Next steps

1. Open an issue and create the next `beta/<feature>` branch from
   `main`. Suggested order: scanner discovery, then presets/config
   extensions, then the local HTTP API.
