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
- Assemble multipage documents from scanned pages.
- Expose a versioned local HTTP API with OpenAPI documentation.
- Run from a CLI or a desktop GUI.
- Work offline with no cloud account and no telemetry.

The current milestone provides the workspace skeleton and the CLI entry point. The eSCL proof of concept is the next step.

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

The command prints the available subcommands. At this stage, `doctor` prints the build stage and the version.

### First run

1. Build the workspace with `cargo build --workspace`.
2. Run `cargo run -p stepbrother-cli -- doctor`.
3. Review the printed version and development stage.

### Options

- `--help`: shows the available commands.
- `--version`: prints the StepBrother version.
- `doctor`: prints local environment and build diagnostics.

## Project structure

```text
StepBrother/
├── crates/
│   ├── stepbrother-core/   # domain model and error taxonomy
│   ├── stepbrother-escl/   # eSCL/AirScan adapter scaffold
│   └── stepbrother-cli/    # command-line interface
├── docs/
│   └── architecture-v1.2.md
├── Cargo.toml
└── README.md
```

## How it works

`stepbrother-core` defines the domain model and the error taxonomy. It does not depend on HTTP, a GUI or a CLI. Protocol adapters depend on the core, and each adapter implements one network protocol.

`stepbrother-escl` is the first adapter. It will expose scanner capabilities, create scan jobs, stream pages and handle cancellation. The local HTTP API and the desktop GUI will use the same core primitives.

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
cargo test --workspace
```

## License

This project is dual-licensed under the MIT License or the Apache License 2.0. See [LICENSE](LICENSE), [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
