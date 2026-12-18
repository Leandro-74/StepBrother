<p align="center"><img src="assets/logo.png" alt="StepBrother logo" width="120"></p>

<h1 align="center">StepBrother</h1>

<p align="center">
  Open-source Rust toolkit for discovering, controlling and scanning network scanners.
</p>

<p align="center">
  <a href="https://github.com/Leandro-74/StepBrother">English</a> | <a href="README.pt-BR.md">Português</a>
</p>

> ⚠️ Early development. The project is at milestone M0; APIs and file formats may change.

## About

StepBrother is a local-first tool for network scanners. It offers users a simple command-line and desktop experience, and gives developers a reusable Rust library and a local HTTP API.

The project starts with eSCL/AirScan because it is the most common open protocol on network scanners. WSD/WS-Scan and IPP Scan are planned for later milestones.

## Features

- Discover eSCL/AirScan scanners on the local network.
- Inspect device capabilities before starting a job.
- Stream pages from the scanner to disk or API clients.
- Scan from flatbed, ADF simplex and ADF duplex sources.
- Assemble multipage documents from scanned pages. (planned)
- Expose a versioned local HTTP API with OpenAPI documentation. (planned)
- Run from a CLI or an interactive terminal UI. (desktop GUI planned)
- Work offline with no cloud account and no telemetry.

The current milestone (M0) includes the workspace skeleton, the core domain model, the eSCL/AirScan adapter, and the `doctor`, `capabilities`, `status` and `scan` CLI commands. Network discovery, the local HTTP API and the desktop GUI are planned for later milestones.

## Requirements

- Rust stable, edition 2024 (MSRV 1.85).
- Windows 10/11 or Linux.
- On Windows, Visual Studio Build Tools with the C++ workload, or the GNU toolchain with MinGW-w64.

### Note for Windows

The MSVC toolchain needs `link.exe`. If Visual Studio Build Tools are not installed, use the GNU toolchain and add the MinGW-w64 `bin` directory to `PATH`:

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
rustup override set stable-x86_64-pc-windows-gnu
cargo test --workspace
```

## Installation

```bash
git clone https://github.com/Leandro-74/StepBrother.git
cd StepBrother
cargo build --workspace
```

## Usage

```bash
cargo run -p stepbrother-cli -- --help
```

The command prints the available subcommands. `doctor` prints the version, development stage, operating system and architecture. The `discover` command only listens passively to mDNS announcements and never connects to a device. The `capabilities`, `status` and `scan` commands talk to an eSCL scanner over the network. The `tui` command opens an interactive terminal UI for the same operations. Running `stepbrother` with no subcommand in a terminal also opens the TUI (including by double-clicking the executable); with piped output it prints the version line and exits, so scripts are unaffected.

### First run

1. Build the workspace with `cargo build --workspace`.
2. Run `cargo run -p stepbrother-cli -- doctor`.
3. Review the printed version and development stage.
4. Discover scanners on the local network: `cargo run -p stepbrother-cli -- discover`. Discovery is passive and does not contact any device.
5. Inspect a scanner: `cargo run -p stepbrother-cli -- capabilities --device http://192.0.2.50`.
6. Check scanner status: `cargo run -p stepbrother-cli -- status --device http://192.0.2.50`.
7. Scan one platen page: `cargo run -p stepbrother-cli -- scan --device http://192.0.2.50 --out scan.jpg`. The defaults are platen source, 200 dpi, JPEG, color mode and A4 page size.

### Options

- `--help`: shows the available commands.
- `--version`: prints the StepBrother version.
- `doctor`: prints local environment and build diagnostics.
- `discover [--timeout <secs>]`: passively lists eSCL scanners advertised over mDNS. No device is contacted.
- `capabilities --device <url>`: prints scanner capabilities per source.
- `status --device <url>`: prints the current scanner state.
- `scan --device <url> --out <path>`: scans pages to a file (platen) or numbered files (ADF). Options: `--source` (`platen`, `adf`, `adf-duplex` or `auto`, which uses the ADF when paper is loaded and the platen otherwise), `--dpi`, `--format`, `--color` and `--page-size`. Add `--preset <name>` to fill the unspecified options from the config file; explicit arguments take precedence over the preset, which takes precedence over the built-in defaults.
- `serve [--host <addr>] [--port <port>] [--token <token>]`: starts the local HTTP API (loopback by default).
- `tui [--device <url>]`: opens the interactive terminal UI. The last connected scanner URL is saved to a TOML config file (`%APPDATA%\StepBrother\config.toml` on Windows, `~/.config/stepbrother/config.toml` on Linux) and reused on the next start. Scanned pages are captured as JPEG and kept in a temporary folder; when a batch finishes, a popup offers to save as JPG (single file, or a numbered-pages folder for multiple pages), save as a single multipage PDF, scan another page, or discard only that scan (returning to the popup of any earlier scan still held). The popup also shows the captured page beside the options — inline when the terminal supports graphics (Sixel, Kitty or iTerm2), as low-resolution half-block characters otherwise — with `Left`/`Right` switching pages and `O` opening the current page in the system viewer. The default output folder is `StepBrother` inside the Documents folder. The scan source defaults to `auto` (ADF when paper is loaded, platen otherwise) and can be changed in the settings form. Press `Ctrl+D` in the TUI to browse discovered scanners and fill the device field; discovery is passive and connects to nothing. Press `Ctrl+P` to cycle the presets from the config file into the form.

### Local HTTP API

Run `cargo run -p stepbrother-cli -- serve` to start the API on `http://127.0.0.1:7878`. It listens on loopback only by default. A non-loopback `--host` requires `--token`; clients then send `Authorization: Bearer <token>` on every route except `/v1/health`.

Main endpoints:

- `GET /v1/health`
- `GET /v1/discover?timeout_secs=5`
- `GET /v1/devices/capabilities?device=<url>`
- `GET /v1/devices/status?device=<url>`
- `POST /v1/scans` with JSON `{device, source, resolution_dpi, color_mode, page_size, output_format}` returns `202` with a job id.
- `GET /v1/jobs` and `GET /v1/jobs/{id}` report job state and pages.
- `POST /v1/jobs/{id}/cancel` cancels a running job.
- `GET /v1/jobs/{id}/pages/{page}` downloads one scanned page.
- `GET /v1/jobs/{id}/document.pdf` downloads all pages as one PDF.
- `GET /v1/events` streams job events as SSE.

Jobs run in the background. Scanned pages are kept in a temporary folder until the server stops.

### Presets

Presets are written by hand in the config file (`%APPDATA%\StepBrother\config.toml` on Windows, `~/.config/stepbrother/config.toml` on Linux). Every field is optional:

```toml
[[presets]]
name = "office-docs"
source = "auto"
dpi = 300
color = "grayscale"
page_size = "a4"
format = "pdf"
output_dir = "C:\\Users\\you\\Documents\\StepBrother"
```

`device_url` can also be set per preset. In the TUI, the `format` field is ignored because the final format is chosen in the completion popup.

## Project structure

```text
StepBrother/
├── crates/
│   ├── stepbrother-core/   # domain model and error taxonomy
│   ├── stepbrother-escl/   # eSCL/AirScan protocol adapter
│   └── stepbrother-cli/    # command-line interface
├── docs/
│   └── architecture-v1.2.md
├── Cargo.toml
└── README.md
```

## How it works

`stepbrother-core` defines the domain model and the error taxonomy. It does not depend on HTTP, a GUI or a CLI. Protocol adapters depend on the core, and each adapter implements one network protocol.

`stepbrother-escl` is the first adapter. It exposes scanner capabilities, creates scan jobs, streams pages and handles cancellation. The local HTTP API and the desktop GUI will use the same core primitives.

## Troubleshooting

- **`link.exe` not found on Windows**: install Visual Studio Build Tools with the C++ workload, or use the GNU toolchain as described above.
- **`gcc` not found with the GNU toolchain**: install MinGW-w64 and add its `bin` directory to `PATH`.
- **Cargo uses the wrong toolchain**: run `rustup show` and check the active toolchain and overrides.

## Contributing

Found a bug or have an idea? Open an [issue](https://github.com/Leandro-74/StepBrother/issues) or send a pull request.

Before sending a change, run:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
```

## License

This project is dual-licensed under the MIT License or the Apache License 2.0. See [LICENSE](LICENSE), [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
