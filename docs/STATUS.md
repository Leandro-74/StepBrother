# Status

Last updated: 2026-12-15.

## Current state

- Milestone M0 is implemented on `main`: workspace skeleton, core domain
  model and error taxonomy, eSCL/AirScan adapter (capabilities, status,
  scan settings XML, HTTP client with scan jobs and streaming) and the CLI
  subcommands `doctor`, `capabilities`, `status` and `scan`.
- Issue #2 was closed by commit `604470c`.
- No work in progress. The next unit of work starts on a short-lived
  `beta/<feature>` branch created from `main` (TUI MVP first); a GitHub
  issue is opened before that work begins.

## Verification

### Windows (local)

- Commit verified: `604470c` (`feat(cli): add capabilities, status and scan commands`).
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed.
- `cargo test --workspace --all-targets`: passed (27 tests).
- Manual checks against a real eSCL scanner on the local network, with
  intentionally blank pages (transport validation only):
  - `doctor` printed version, stage, OS and architecture.
  - `capabilities` and `status` returned parsed device data.
  - Platen scan saved a valid JPEG (61,008 bytes, 1680x2195).
  - ADF scan saved one blank page to a numbered file.
  - A PDF request was answered with JPEG by the device; the CLI saved it
    with the `.jpg` extension and printed a warning.
  - Offline device, invalid URL, mismatched output extension and `--dpi 0`
    failed with a clear error and a non-zero exit code (no panic).

### CI (GitHub Actions)

- Run `49547493298` for commit `604470c`: passed on 2026-12-15.
- `Test (ubuntu-latest)`: passed (fmt, Clippy, tests).
- `Test (windows-latest)`: passed (fmt, Clippy, tests).
- `Security audit`: passed (`cargo audit`, Ubuntu only).

### Linux (local)

- Not verified on a local Linux machine in this session. Linux coverage is
  the CI `ubuntu-latest` job above.

## Known issues

- The real scanner used for validation ignores the requested resolution,
  scan region and document format, and an empty ADF still returns a blank
  page. See `docs/PITFALLS.md`. Behavior is device-dependent.
- Discovery (mDNS), the local HTTP API, presets, multipage document
  assembly, the TUI and the desktop GUI are not implemented yet.

## Next steps

1. Open an issue and create `beta/tui-mvp` from `main` for the terminal UI
   (ratatui + crossterm MVP with persisted device URL config).
2. Later betas, one feature at a time: scanner discovery, presets,
   multipage assembly, local HTTP API.
