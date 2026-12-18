<p align="center"><img src="assets/logo.png" alt="StepBrother logo" width="120"></p>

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
- Montar documentos com várias páginas a partir das páginas digitalizadas. (planejado)
- Expor uma API HTTP local versionada com documentação OpenAPI. (planejado)
- Operar por CLI ou por interface terminal interativa. (aplicativo desktop planejado)
- Funcionar offline, sem conta na nuvem e sem telemetria.

O marco atual (M0) inclui o esqueleto do espaço de trabalho, o modelo de domínio do núcleo, o adaptador eSCL/AirScan e os comandos de CLI `doctor`, `capabilities`, `status` e `scan`. A descoberta na rede, a API HTTP local e o aplicativo desktop estão planejados para marcos posteriores.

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

O comando mostra os subcomandos disponíveis. O `doctor` mostra a versão, o estágio de desenvolvimento, o sistema operacional e a arquitetura. O comando `discover` apenas escuta passivamente anúncios mDNS e nunca se conecta a um equipamento. Os comandos `capabilities`, `status` e `scan` conversam com um scanner eSCL pela rede. O comando `tui` abre uma interface terminal interativa para as mesmas operações. Executar `stepbrother` sem subcomando num terminal também abre a TUI (inclusive por duplo clique no executável); com saída redirecionada, imprime a linha de versão e sai, sem afetar scripts.

### Primeira execução

1. Compile o espaço de trabalho com `cargo build --workspace`.
2. Execute `cargo run -p stepbrother-cli -- doctor`.
3. Confira a versão e o estágio de desenvolvimento impressos.
4. Descubra scanners na rede local: `cargo run -p stepbrother-cli -- discover`. A descoberta é passiva e não contata nenhum equipamento.
5. Inspecione um scanner: `cargo run -p stepbrother-cli -- capabilities --device http://192.0.2.50`.
6. Confira o status do scanner: `cargo run -p stepbrother-cli -- status --device http://192.0.2.50`.
7. Digitalize uma página no vidro: `cargo run -p stepbrother-cli -- scan --device http://192.0.2.50 --out scan.jpg`. Os padrões são fonte vidro, 200 dpi, JPEG, modo de cor e página A4.

### Opções

- `--help`: mostra os comandos disponíveis.
- `--version`: mostra a versão do StepBrother.
- `doctor`: mostra diagnóstico do ambiente local e da compilação.
- `discover [--timeout <secs>]`: lista passivamente scanners eSCL anunciados via mDNS. Nenhum equipamento é contatado.
- `capabilities --device <url>`: mostra as capacidades do scanner por fonte.
- `status --device <url>`: mostra o estado atual do scanner.
- `scan --device <url> --out <path>`: digitaliza páginas para um arquivo (vidro) ou arquivos numerados (ADF). Opções: `--source` (`platen`, `adf`, `adf-duplex` ou `auto`, que usa o ADF quando há papel carregado e o vidro caso contrário), `--dpi`, `--format`, `--color` e `--page-size`. Adicione `--preset <nome>` para preencher as opções não especificadas a partir do arquivo de configuração; argumentos explícitos têm precedência sobre o preset, que tem precedência sobre os padrões internos.
- `serve [--host <addr>] [--port <port>] [--token <token>]`: inicia a API HTTP local (loopback por padrão).
- `tui [--device <url>]`: abre a interface terminal interativa. A última URL de scanner conectado é salva em um arquivo de configuração TOML (`%APPDATA%\StepBrother\config.toml` no Windows, `~/.config/stepbrother/config.toml` no Linux) e reutilizada na próxima abertura. As páginas são capturadas em JPEG e mantidas numa pasta temporária; quando um lote termina, um popup oferece salvar em JPG (arquivo único, ou pasta com páginas numeradas para várias páginas), salvar como um único PDF multipágina, escanear outra página ou descartar apenas aquele scan (voltando ao popup de um scan anterior ainda guardado). O popup também mostra a página capturada ao lado das opções — inline quando o terminal suporta gráficos (Sixel, Kitty ou iTerm2) ou em caracteres de meio-bloco de baixa resolução como alternativa — com `Left`/`Right` trocando de página e `O` abrindo a página atual no visualizador do sistema. A pasta de saída padrão é `StepBrother` dentro da pasta Documentos. A fonte de digitalização padrão é `auto` (ADF quando há papel carregado, vidro caso contrário) e pode ser alterada no formulário de configurações. Pressione `Ctrl+D` na TUI para navegar pelos scanners descobertos e preencher o campo de equipamento; a descoberta é passiva e não se conecta a nada. Pressione `Ctrl+P` para ciclar os presets do arquivo de configuração no formulário.

### API HTTP local

Execute `cargo run -p stepbrother-cli -- serve` para iniciar a API em `http://127.0.0.1:7878`. Ela escuta somente em loopback por padrão. Um `--host` não-loopback exige `--token`; os clientes então enviam `Authorization: Bearer <token>` em todas as rotas, exceto `/v1/health`.

Principais endpoints:

- `GET /v1/health`
- `GET /v1/discover?timeout_secs=5`
- `GET /v1/devices/capabilities?device=<url>`
- `GET /v1/devices/status?device=<url>`
- `POST /v1/scans` com JSON `{device, source, resolution_dpi, color_mode, page_size, output_format}` retorna `202` com um id de job.
- `GET /v1/jobs` e `GET /v1/jobs/{id}` reportam estado e páginas do job.
- `POST /v1/jobs/{id}/cancel` cancela um job em execução.
- `GET /v1/jobs/{id}/pages/{page}` baixa uma página digitalizada.
- `GET /v1/jobs/{id}/document.pdf` baixa todas as páginas como um único PDF.
- `GET /v1/events` transmite eventos de jobs via SSE.

Os jobs executam em segundo plano. As páginas ficam numa pasta temporária até o servidor parar.

### Presets

Os presets são escritos manualmente no arquivo de configuração (`%APPDATA%\StepBrother\config.toml` no Windows, `~/.config/stepbrother/config.toml` no Linux). Todos os campos são opcionais:

```toml
[[presets]]
name = "office-docs"
source = "auto"
dpi = 300
color = "grayscale"
page_size = "a4"
format = "pdf"
output_dir = "C:\\Users\\voce\\Documents\\StepBrother"
```

`device_url` também pode ser definido por preset. Na TUI, o campo `format` é ignorado porque o formato final é escolhido no popup de conclusão.

## Estrutura do projeto

```text
StepBrother/
├── crates/
│   ├── stepbrother-core/   # modelo de domínio e taxonomia de erros
│   ├── stepbrother-escl/   # adaptador do protocolo eSCL/AirScan
│   └── stepbrother-cli/    # interface de linha de comando
├── docs/
│   └── architecture-v1.2.md
├── Cargo.toml
└── README.md
```

## Como funciona

`stepbrother-core` define o modelo de domínio e a taxonomia de erros. Ele não depende de HTTP, GUI ou CLI. Os adaptadores de protocolo dependem do núcleo, e cada adaptador implementa um protocolo de rede.

`stepbrother-escl` é o primeiro adaptador. Ele expõe as capacidades do scanner, cria trabalhos de digitalização, transmite páginas em fluxo contínuo e trata cancelamento. A API HTTP local e o aplicativo desktop vão usar as mesmas primitivas do núcleo.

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
cargo test --workspace --all-targets
```

## Licença

Este projeto tem licença dupla: MIT ou Apache License 2.0. Veja [LICENSE](LICENSE), [LICENSE-MIT](LICENSE-MIT) e [LICENSE-APACHE](LICENSE-APACHE).
