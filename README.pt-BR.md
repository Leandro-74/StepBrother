<h1 align="center">StepBrother</h1>

<p align="center">
  Kit de ferramentas de código aberto em Rust para descobrir, controlar e digitalizar scanners de rede.
</p>

<p align="center">
  <a href="https://github.com/Leandro-74/StepBrother">English</a> | <a href="README.pt-BR.md">Português</a>
</p>

> ⚠️ Desenvolvimento inicial. O projeto está no marco M0; APIs e formatos de arquivo podem mudar.

## Sobre

StepBrother é uma ferramenta com processamento local para scanners de rede. Ela oferece uma experiência simples em linha de comando e em aplicativo desktop, e oferece aos desenvolvedores uma biblioteca Rust reutilizável e uma API HTTP local.

O projeto começa com eSCL/AirScan porque é o protocolo aberto mais comum em scanners de rede. WSD/WS-Scan e IPP Scan estão planejados para marcos posteriores.

## Funcionalidades

- Descobrir scanners eSCL/AirScan na rede local.
- Consultar as capacidades do equipamento antes de iniciar um trabalho.
- Transmitir páginas do scanner para disco ou para clientes da API sem carregar lotes inteiros na memória.
- Digitalizar no vidro, no ADF simplex e no ADF duplex.
- Montar documentos com várias páginas a partir das páginas digitalizadas.
- Expor uma API HTTP local versionada com documentação OpenAPI.
- Operar por CLI ou por aplicativo desktop.
- Funcionar offline, sem conta na nuvem e sem telemetria.

O marco atual fornece o esqueleto do espaço de trabalho e o ponto de entrada da CLI. A prova de conceito do eSCL é o próximo passo.

## Requisitos

- Rust stable, edição 2024 (MSRV 1.85).
- Windows 10/11 ou Linux.
- No Windows, Visual Studio Build Tools com a carga de trabalho C++, ou o conjunto de ferramentas GNU com MinGW-w64.

### Nota para Windows

O conjunto de ferramentas MSVC precisa de `link.exe`. Se o Visual Studio Build Tools não estiver instalado, use o conjunto de ferramentas GNU e adicione o diretório `bin` do MinGW-w64 ao `PATH`:

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
rustup override set stable-x86_64-pc-windows-gnu
cargo test --workspace
```

## Instalação

```bash
git clone https://github.com/Leandro-74/StepBrother.git
cd StepBrother
cargo build --workspace
```

## Uso

```bash
cargo run -p stepbrother-cli -- --help
```

O comando mostra os subcomandos disponíveis. Neste estágio, `doctor` mostra o estágio de compilação e a versão.

### Primeira execução

1. Compile o espaço de trabalho com `cargo build --workspace`.
2. Execute `cargo run -p stepbrother-cli -- doctor`.
3. Confira a versão e o estágio de desenvolvimento impressos.

### Opções

- `--help`: mostra os comandos disponíveis.
- `--version`: mostra a versão do StepBrother.
- `doctor`: mostra diagnóstico do ambiente local e da compilação.

## Estrutura do projeto

```text
StepBrother/
├── crates/
│   ├── stepbrother-core/   # modelo de domínio e taxonomia de erros
│   ├── stepbrother-escl/   # esqueleto do adaptador eSCL/AirScan
│   └── stepbrother-cli/    # interface de linha de comando
├── docs/
│   └── architecture-v1.2.md
├── Cargo.toml
└── README.md
```

## Como funciona

`stepbrother-core` define o modelo de domínio e a taxonomia de erros. Ele não depende de HTTP, GUI ou CLI. Os adaptadores de protocolo dependem do núcleo, e cada adaptador implementa um protocolo de rede.

`stepbrother-escl` é o primeiro adaptador. Ele vai expor as capacidades do scanner, criar trabalhos de digitalização, transmitir páginas em fluxo contínuo e tratar cancelamento. A API HTTP local e o aplicativo desktop vão usar as mesmas primitivas do núcleo.

## Solução de problemas

- **`link.exe` não encontrado no Windows**: instale o Visual Studio Build Tools com a carga de trabalho C++, ou use o conjunto de ferramentas GNU conforme descrito acima.
- **`gcc` não encontrado com o conjunto de ferramentas GNU**: instale o MinGW-w64 e adicione o diretório `bin` ao `PATH`.
- **O Cargo usa o conjunto de ferramentas errado**: execute `rustup show` e confira o conjunto de ferramentas ativo e as substituições.

## Contribuição

Encontrou um problema ou tem uma ideia? Abra um [relato de problema](https://github.com/Leandro-74/StepBrother/issues) ou envie uma [alteração](https://github.com/Leandro-74/StepBrother/pulls).

Antes de enviar uma alteração, execute:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Licença

Este projeto tem licença dupla: MIT ou Apache License 2.0. Veja [LICENSE](LICENSE), [LICENSE-MIT](LICENSE-MIT) e [LICENSE-APACHE](LICENSE-APACHE).
