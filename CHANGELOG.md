# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- TUI scans can be previewed before saving: the completion popup now
  shows the captured page beside the save options — inline when the
  terminal supports graphics (Sixel, Kitty or iTerm2), as low-resolution
  half-block characters otherwise — with `Left`/`Right` switching pages
  and `O` opening the current page in the system viewer.
- Captured pages are now held per scan: discarding in the completion
  popup drops only the most recent scan and returns to the previous
  scan's popup, while saving combines every held scan in capture order.

## [0.1.1] - 2026-12-15

### Fixed

- Bare invocation in an interactive terminal (including double-clicking
  the executable) now opens the TUI instead of printing one line and
  exiting immediately. Non-terminal output keeps the previous behavior.

## [0.1.0] - 2026-12-15

### Added

- Initial Rust workspace with `stepbrother-core`, `stepbrother-escl` and
  `stepbrother-cli`.
- Architecture proposal v1.2 under `docs/`.
- CI for formatting, Clippy, tests and dependency audit.
- eSCL capabilities and status XML parsing.
- Scan settings XML generation validated against device capabilities
  (source, resolution, format and color mode).
- Async eSCL HTTP client with scan job creation, page streaming
  (503 retry, 404 end of batch) and cancellation.
- CLI subcommands `doctor`, `capabilities`, `status` and `scan`, streaming
  pages to disk (single file for platen, numbered files for ADF).
- Interactive terminal UI (`tui` subcommand) with ratatui/crossterm:
  connect, capabilities and status panels, scan settings form, progress
  log and cancellation. The last connected device URL is persisted in a
  TOML config file. Finished scans go to a popup that saves the captured
  pages (default folder `StepBrother` inside Documents) as a single JPG
  file, a numbered-pages JPG folder, or one multipage PDF, or scans
  another page. The scan source defaults to `auto` in the TUI (also
  available as `--source auto` in the CLI): the ADF is used when paper is
  loaded, otherwise the platen.
- Passive mDNS discovery of eSCL scanners: the `discover` CLI command
  and a `Ctrl+D` picker in the TUI list AirScan (`_uscan`/`_uscans`/
  `_escl`) advertisers without contacting any device.
- Scan presets in the config file (`[[presets]]`): `scan --preset <name>`
  in the CLI (explicit arguments override, then preset, then defaults)
  and `Ctrl+P` cycling in the TUI.
- Local HTTP API (`serve` subcommand, new `stepbrother-api` crate):
  health, passive discovery, device capabilities/status, asynchronous
  scan jobs with page and assembled-PDF downloads, job cancellation
  and an SSE event stream. Loopback-only by default, optional bearer
  token, loopback `Host` validation.
