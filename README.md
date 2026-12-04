# StepBrother

Open-source Rust toolkit for discovering, controlling and scanning network scanners.

StepBrother is built around a reusable core, with a local HTTP API and ready-to-use CLI and desktop interfaces planned. The first protocol target is **eSCL/AirScan**. WSD/WS-Scan and IPP Scan are planned for later milestones.

> **Status:** early development (M0). The repository currently contains the Rust workspace skeleton and the architecture proposal. The next step is the eSCL proof of concept against real hardware.

## Why

Vendor scanner applications are often closed, GUI-only and hard to automate. StepBrother treats a network scanner as a programmable local resource with a stable contract.

- Local-first: no cloud, no account, no telemetry.
- Streaming: pages go from the scanner to disk or API clients without loading whole batches into memory.
- Reusable: the core library, CLI and API share the same domain primitives.
- Cross-platform: Windows and Linux.

## Repository layout

```text
crates/
  stepbrother-core/   # Domain model and error taxonomy; no HTTP, GUI or CLI
  stepbrother-escl/   # eSCL/AirScan adapter (proof of concept in progress)
  stepbrother-cli/    # Command-line interface
docs/
  architecture-v1.2.md
```

The planned expansion adds `stepbrother-api` (HTTP/OpenAPI), `stepbrother-gui` (desktop) and protocol adapters for WSD/WS-Scan and IPP Scan.

## Requirements

- Rust stable, edition 2024 (MSRV 1.85)
- Windows 10/11 or Linux
- On Windows, either Visual Studio Build Tools with the C++ workload (MSVC) or the GNU toolchain with MinGW-w64.

## Build and test

```sh
cargo build --workspace
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

### Windows local note

If `link.exe` is not available, use the GNU toolchain and make sure `gcc` from MinGW-w64 is on `PATH`:

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
rustup override set stable-x86_64-pc-windows-gnu
cargo test --workspace
```

## Documentation

- [Architecture proposal v1.2](docs/architecture-v1.2.md)

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
