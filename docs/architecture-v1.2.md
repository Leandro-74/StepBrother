# Relatório de concepção — ferramenta open source em Rust para digitalização e controle de scanners

**Versão:** 1.2 (Ajuste de escopo: Rede-only, Windows & Linux)

**Data:** 04/12/2026

**Status:** guia de arquitetura e produto

**Público:** desenvolvedores, mantenedores e integradores

## 1. Resumo executivo

A ferramenta proposta é uma aplicação open source, escrita em Rust, para descobrir, controlar e operar scanners de documentos em rede local. Ela nasce como substituta de aplicativos proprietários de fabricantes, mas seu núcleo não é um aplicativo fechado: é uma **biblioteca reutilizável**, acompanhada de uma **API local** e de interfaces prontas (CLI e GUI).

O princípio central é separar o **domínio de digitalização** dos **protocolos de cada fabricante**. A aplicação consome uma abstração estável (`ScannerBackend`) baseada em streaming, e os adaptadores concretos implementam protocolos de rede como eSCL/AirScan, WSD/WS-Scan e IPP Scan. Assim, outras aplicações podem usar a mesma estrutura de comunicação sem reimplementar o controle do equipamento.

A construção do produto segue uma ordem incremental:

1. **Núcleo Rust** com modelos, máquina de estados de trabalhos, descoberta em rede, armazenamento em streaming e taxonomia de erros.

2. **Adaptador eSCL/AirScan** como primeira implementação, por ser o protocolo aberto mais difundido em scanners de rede.

3. **CLI** para validar o núcleo em hardware real desde o início.

4. **API HTTP local** versionada, com OpenAPI, autenticação local e suporte completo a montagem de documentos.

5. **GUI desktop** consumindo a mesma API local (em modo embarcado ou cliente), garantindo paridade de recursos.

6. **Adaptadores de rede adicionais** (WSD/WS-Scan e IPP Scan) somente depois que o caminho principal estiver estável.

O produto é local-first: sem nuvem, sem telemetria, sem conta obrigatória e sem dependência de serviços externos em tempo de execução.

## 2. Contexto e problema

Aplicativos de fabricante costumam ser fechados, específicos de plataforma, centrados em uma interface gráfica e pouco automatizáveis. Em muitos casos:

* exigem conta, nuvem ou conexão com a internet;

* não expõem uma API local reutilizável;

* dificultam fluxos repetitivos, integração com outros programas e operação em lote;

* dependem de drivers ou bibliotecas proprietárias;

* mudam de comportamento entre versões e modelos;

* não documentam o protocolo de comunicação;

* tratam o scanner como um acessório de um aplicativo, não como um dispositivo programável.

O objetivo desta ferramenta é tratar o scanner como um **recurso de rede local com contrato estável**. O usuário final ganha um aplicativo funcional; o desenvolvedor ganha uma biblioteca e uma API para integrar a digitalização em outros fluxos.

## 3. Objetivos e não objetivos

### 3.1 Objetivos

* Descobrir scanners disponíveis na rede local (HTTP e HTTPS) entre interfaces cabeadas e Wi-Fi.

* Consultar capacidades reais do equipamento antes de iniciar um trabalho.

* Configurar origem, resolução, modo de cor, duplex, tamanho de página e formato de saída.

* Executar digitalizações simples, em lote e com múltiplas páginas via streaming.

* Acompanhar o progresso, cancelar trabalhos e recuperar resultados sem carregar lotes inteiros em memória.

* Montar documentos com várias páginas, permitindo revisar, reordenar, excluir e girar páginas.

* Salvar em PDF, JPEG, PNG ou TIFF, preservando ao máximo os bytes originais produzidos pelo scanner.

* Oferecer uma API HTTP local versionada, com documentação OpenAPI.

* Oferecer uma biblioteca Rust com API assíncrona e sem dependência de GUI.

* Funcionar offline (apenas LAN local) e sem telemetria.

* Ser multiplataforma: **Windows e Linux**.

* Permitir adaptadores de protocolo isolados e testáveis.

* Ter instalação portátil no Windows, sem privilégios de administrador.

### 3.2 Não objetivos

* **Protocolos USB (SANE/WIA/etc.) e drivers locais:** o escopo é estritamente focado em scanners acessíveis via rede (TCP/IP).

* **Suporte a macOS:** o projeto foca exclusivamente em Windows e Linux.

* OCR, classificação documental, extração de campos, heurísticas próprias de análise de qualidade ou gestão de acervo. Essas responsabilidades pertencem às aplicações consumidoras.

* Impressão. O foco é digitalização; funções de impressão podem existir apenas como diagnóstico do equipamento, se fizerem parte do mesmo protocolo.

* Assinatura digital, certificação ou carimbo de documentos.

* Sincronização em nuvem, contas de usuário ou colaboração remota.

* Contornar autenticação, TLS pinning ou proteções técnicas de aplicativos de fabricante.

* Substituir drivers de impressão do sistema operacional.

* Ser um serviço multiusuário de rede. A API é local por padrão; exposição em LAN é opcional e controlada.

## 4. Personas e casos de uso

### 4.1 Personas

* **Usuário final:** quer digitalizar documentos pela rede com poucos cliques, revisar páginas e salvar um PDF.

* **Desenvolvedor integrador:** quer chamar uma biblioteca Rust ou uma API local para digitalizar sem conhecer o protocolo do scanner.

* **Automação/script:** quer executar digitalizações em lote, com configurações fixas, a partir de uma CLI ou de um serviço.

* **Suporte/diagnóstico:** precisa identificar modelo, capacidades, status e erros de comunicação na rede.

### 4.2 Casos de uso principais

1. Descobrir scanners na rede local e escolher um dispositivo.

2. Digitalizar uma única página no vidro (flatbed) e salvar em PDF.

3. Digitalizar um lote no alimentador (ADF), incluindo frente e verso.

4. Digitalizar página a página, anexando cada página a um documento em montagem.

5. Revisar miniaturas, reordenar, girar e excluir páginas antes de salvar.

6. Repetir uma digitalização com um preset salvo.

7. Integrar a digitalização em outro programa por API HTTP.

8. Executar um trabalho em lote por CLI, sem interface gráfica.

9. Diagnosticar por que um scanner não aparece na rede (ex: roteamento entre Wi-Fi/cabo, firewall) ou por que um trabalho falhou.

## 5. Requisitos funcionais

### 5.1 Descoberta de dispositivos

* Descoberta automática por mDNS/DNS-SD, incluindo `_uscan._tcp` (HTTP) e `_uscans._tcp` (HTTPS) usados por eSCL/AirScan.

* Descoberta por SSDP/WSD, quando aplicável.

* Inclusão manual por endereço IP, hostname ou URI (essencial para redes onde o multicast mDNS não atravessa entre Wi-Fi e Ethernet).

* Listagem com nome amigável, modelo, fabricante, endereço IP/URI, política TLS e status.

* Atualização manual e periódica da lista.

* Cache de dispositivos conhecidos, com possibilidade de remover entradas.

* Diagnóstico claro quando a descoberta automática não funciona (ex: firewall do Windows/Linux, isolamento de cliente Wi-Fi/AP isolation).

### 5.2 Capacidades do equipamento

Antes de iniciar um trabalho, a ferramenta deve consultar e normalizar:

* origens disponíveis: flatbed, ADF simplex, ADF duplex;

* resoluções suportadas;

* modos de cor: cor, escala de cinza, preto e branco;

* tamanhos de página e áreas de digitalização;

* formatos de saída suportados;

* quantidade máxima de páginas por trabalho, quando informada;

* opções de compressão e qualidade;

* recursos opcionais **nativos do equipamento**, como detecção de página em branco, correção de inclinação ou remoção de bordas (ativados apenas se anunciados pelo scanner).

As capacidades devem ser expostas em um modelo interno estável, mas o payload bruto do protocolo deve ser preservado para diagnóstico.

### 5.3 Configurações de digitalização

* Origem: flatbed, ADF, ADF duplex.

* Resolução: validada contra as capacidades.

* Modo de cor.

* Tamanho de página e orientação.

* Formato de saída.

* Compressão/qualidade, quando suportada.

* Brilho, contraste e saturação apenas se o equipamento oferecer suporte real.

* Presets nomeados, com valores padrão por dispositivo.

Configurações inválidas devem falhar antes de o trabalho começar, com mensagem clara.

### 5.4 Ciclo de vida de trabalhos

Estados:

```
queued -> preparing -> scanning -> processing -> completed
                    \-> canceling -> canceled
                    \-> failed
completed -> expired (após política de retenção)
```

Requisitos:

* Criar trabalho com configurações explícitas.

* Enfileirar por dispositivo; evitar dois trabalhos simultâneos no mesmo equipamento.

* Informar progresso: página atual, páginas concluídas, fase.

* Permitir cancelamento quando o protocolo suportar.

* Permitir polling e eventos em tempo real (SSE).

* Aplicar timeout por fase e timeout total.

* Retentativas somente quando a falha for transitória (ex: HTTP `503` durante aquecimento ou transição de página no ADF).

* Chave de idempotência para evitar trabalhos duplicados em chamadas repetidas.

* Limpeza automática de trabalhos e artefatos antigos.

### 5.5 Montagem de documentos

* Um trabalho pode produzir uma ou várias páginas (artefatos).

* O núcleo e a API devem expor sessões de montagem de documentos (`Document`), permitindo anexar páginas de trabalhos diferentes.

* Reordenar, girar (90°, 180°, 270°), excluir e restaurar páginas.

* Gerar e servir miniaturas sob demanda para visualização.

* Exibir alertas de página em branco apenas quando o próprio scanner/protocolo reportar essa condição (sem processamento pesado de imagem no núcleo).

* Salvar o documento final em PDF multipágina ou exportar páginas individuais.

* Evitar recodificação desnecessária: quando o scanner entregar PDF, preservar as páginas; quando entregar imagem, incorporar a imagem sem perda, se o formato permitir.

### 5.6 Saída e armazenamento

* Formatos iniciais: PDF, JPEG e PNG. TIFF pode entrar como extensão.

* Nomes de arquivo seguros, com caracteres inválidos tratados (compatíveis com NTFS no Windows e ext4/btrfs no Linux).

* Escrita atômica: gravar em arquivo temporário via streaming e renomear ao final.

* Checksum SHA-256 calculado durante o streaming de escrita de cada artefato.

* Diretório de trabalho configurável.

* Limpeza de temporários após download confirmado ou expiração.

* Política de retenção configurável.

* Nenhum documento deve ser apagado silenciosamente antes de o usuário ou consumidor confirmar o recebimento ou atingir o TTL configurado.

### 5.7 Status e diagnóstico do dispositivo

* Online/offline e latência de rede.

* Ocioso, ocupado, aquecendo ou em erro.

* Estados físicos reportados: tampa aberta, falta de papel, atolamento, ADF vazio.

* Versão de firmware/modelo, quando disponível.

* Diagnóstico de protocolo: endpoint usado, status TLS/certificado, capacidades brutas, último erro.

### 5.8 Presets

* Conjuntos nomeados de configurações.

* Presets globais e por dispositivo.

* Validação contra as capacidades atuais.

* Importação/exportação em JSON ou TOML.

### 5.9 CLI

Comandos sugeridos:

```
scanner list
scanner add <uri-ou-ip>              # inclusão manual quando mDNS estiver bloqueado
scanner trust <device>                # inspeciona e confia no certificado TLS (TOFU)
scanner capabilities <device>
scanner scan --device <id> --source adf --duplex --dpi 300 --format pdf --out arquivo.pdf
scanner jobs
scanner job <id>
scanner cancel <id>
scanner serve
scanner doctor
```

A CLI deve ser útil tanto para uso manual quanto para scripts e automações, com suporte a saída em JSON (`--json`).

### 5.10 API HTTP local

* API REST/JSON versionada (`/v1`).

* OpenAPI gerado a partir do código.

* Autenticação por token local armazenado com permissão restrita ao usuário atual.

* Bind em `127.0.0.1` por padrão.

* Exposição opcional em LAN com pareamento, token com expiração e TLS.

* SSE para eventos de progresso (compatível com clientes autenticados via `fetch` streaming ou ticket efêmero).

* Download de artefatos por streaming.

* Formato de erro padronizado (RFC 9457).

* Limites de tamanho de requisição e de concorrência.

### 5.11 Biblioteca Rust

* API assíncrona, independente de GUI e de servidor HTTP.

* Traits públicos para backends, descoberta, armazenamento e eventos.

* Feature flags para adaptadores de rede.

* Sem dependência obrigatória de runtime específico de interface.

* Documentação com exemplos e testes de contrato.

### 5.12 GUI desktop

* Consome a API local (em modo embarcado ou conectada a uma instância local), garantindo que toda funcionalidade de interface também exista na API.

* Descoberta e seleção de scanner, inclusão manual por IP e fluxo simples para confiar em certificados autoassinados (TOFU).

* Configurações em painel simples, com presets.

* Pré-visualização da primeira página.

* Digitalização com progresso e cancelamento.

* Montagem de páginas com miniaturas.

* Salvar/exportar.

* Diagnóstico e logs acessíveis.

* Interface em português e inglês, com possibilidade de outras localizações.

* Acessibilidade: navegação por teclado, contraste e textos claros.

## 6. Requisitos não funcionais

### 6.1 Desempenho

* Primeira página em tempo compatível com o equipamento e a resolução escolhida.

* Suporte a lotes grandes de ADF sem carregar todas as páginas em memória.

* Streaming ponta a ponta: do scanner (via rede) para o disco e do disco para a API/cliente.

* Uso de memória previsível em 300 e 600 dpi.

### 6.2 Confiabilidade

* Recuperação após queda do processo: trabalhos incompletos encontrados na inicialização devem ser marcados como `failed` (ou `interrupted`), nunca como concluídos.

* Arquivos parciais devem ser removidos ou marcados como inválidos.

* Cancelamento não deve deixar o dispositivo preso.

* Timeouts e retentativas devem ser explícitos.

### 6.3 Segurança e privacidade

* Nenhuma telemetria, analytics ou envio para nuvem.

* Nenhuma conta obrigatória.

* API local por padrão, com token.

* Exposição em LAN apenas por decisão explícita.

* **Política TLS para scanners:** validação TLS ativa por padrão. Para scanners com certificados autoassinados (`_uscans._tcp`), adotar **TOFU (Trust On First Use)** com pinning do fingerprint SHA-256 por dispositivo após confirmação do usuário; nunca desativar validação TLS globalmente.

* Logs sem conteúdo de documentos, credenciais ou caminhos pessoais completos.

* Arquivos temporários e arquivo de token com permissões restritas ao usuário atual (ACL no Windows e `0600` no Linux).

* Limpeza de artefatos conforme política.

* Dependências auditadas (`cargo audit`) e lockfile versionado.

### 6.4 Portabilidade

* **Windows 10/11 e Linux** (x86_64 e ARM64).

* Builds portáteis no Windows (executável único sem instalador obrigatório).

* Sem necessidade de privilégios de administrador para operar.

* Documentação de regras de firewall (Windows Defender Firewall e `ufw`/`firewalld` no Linux) para mDNS e descoberta na rede.

### 6.5 Manutenibilidade

* Workspace Rust enxuto no início, crescendo para novos crates apenas quando houver fronteira real.

* Erros tipados, sem `unwrap`/`expect` em caminhos de produção.

* Testes unitários, de integração e de contrato.

* Versionamento semântico.

* Changelog e documentação de compatibilidade.

### 6.6 Licenciamento

* Licença permissiva, preferencialmente dual `MIT OR Apache-2.0` (padrão do ecossistema Rust).

* Verificação de licenças de dependências.

## 7. Arquitetura proposta

### 7.1 Visão geral

```
┌─────────────────────────────────────────────────────────────┐
│                         Interfaces                          │
│  CLI (núcleo ou API)   GUI desktop (via API)   Integradores │
└───────────────┬──────────────────┬─────────────────┬────────┘
                │                  ▼                 ▼
                │       ┌───────────────────────────────┐
                │       │        API HTTP local         │
                │       └──────────────┬────────────────┘
                ▼                      ▼
┌─────────────────────────────────────────────────────────────┐
│                      Núcleo (Rust)                          │
│  DeviceRegistry  JobManager  DocumentSession  Presets       │
│  Capabilities    Errors      Events           Storage       │
└───────────────┬─────────────────────────────────────────────┘
                │
                ▼
┌─────────────────────────────────────────────────────────────┐
│                  Abstração de backend                       │
│  ScannerBackend  Discovery  ArtifactStore                   │
└───────┬──────────────────────┬──────────────────────┬───────┘
        ▼                      ▼                      ▼
   eSCL/AirScan            WSD/WS-Scan             IPP Scan
        │                      │                      │
        ▼                      ▼                      ▼
┌─────────────────────────────────────────────────────────────┐
│                    Scanners em Rede (LAN)                   │
└─────────────────────────────────────────────────────────────┘
```

### 7.2 Organização em crates (Evolutiva)

Como o projeto é focado em rede e não exige bindings de drivers nativos de SO (SANE/WIA), o workspace permanece leve e 100% Rust puro:

**Fase inicial (M0–M2):**

```
crates/
├── scanner-core/          # modelos, traits, máquina de estados, erros, storage, discovery
├── scanner-escl/          # adaptador eSCL/AirScan + mock server para testes
├── scanner-api/           # servidor HTTP (axum), OpenAPI, autenticação, SSE
└── scanner-cli/           # CLI (valida o núcleo e a API)
```

**Expansão planejada (M3+):**

```
crates/
├── scanner-gui/           # aplicativo desktop Windows/Linux (M3)
├── scanner-wsd/           # adaptador WSD/WS-Scan (M4)
└── scanner-ipp/           # adaptador IPP Scan (M4)
```

Regras de dependência:

* `scanner-core` não depende de HTTP, GUI ou CLI.

* Adaptadores dependem de `scanner-core` e de suas próprias bibliotecas de protocolo.

* `scanner-api` e `scanner-cli` dependem do núcleo.

* `scanner-gui` consome a API local.

* O núcleo não conhece detalhes de fabricante.

### 7.3 Traits principais (Baseados em streaming)

O contrato do backend reflete o fluxo real de protocolos como eSCL (consumo sequencial de páginas via streaming):

```rust
use std::pin::Pin;
use bytes::Bytes;
use futures_core::Stream;

pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, ScannerError>> + Send>>;

pub struct DocumentStream {
    pub content_type: String,
    pub content_length: Option<u64>,
    pub stream: ByteStream,
}

#[async_trait]
pub trait ScannerBackend: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;

    async fn capabilities(&self) -> Result<Capabilities, ScannerError>;
    async fn start_scan(&self, request: ScanRequest) -> Result<JobId, ScannerError>;
    async fn job_status(&self, id: &JobId) -> Result<JobStatus, ScannerError>;

    /// Obtém a próxima página/documento do trabalho em streaming.
    /// Retorna `Ok(None)` quando não houver mais páginas (ex: HTTP 404 no eSCL).
    async fn next_document(&self, id: &JobId) -> Result<Option<DocumentStream>, ScannerError>;

    async fn cancel(&self, id: &JobId) -> Result<(), ScannerError>;
}

#[async_trait]
pub trait Discovery: Send + Sync {
    async fn discover(&self) -> Result<Vec<DiscoveredDevice>, ScannerError>;
}
```

O `JobManager` no núcleo consome `next_document` em loop até receber `Ok(None)`, gravando cada página diretamente no `ArtifactStore` em disco, calculando o SHA-256 em tempo real e emitindo eventos de progresso.

### 7.4 Máquina de estados

* `JobManager` mantém o estado autoritativo.

* Cada dispositivo tem uma fila e limite de concorrência igual a 1.

* Eventos são publicados em um barramento interno (`tokio::sync::broadcast`).

* Cancelamento usa `CancellationToken`.

* Persistência de estado permite detectar e limpar trabalhos interrompidos após reinício.

### 7.5 Modelo de domínio

Entidades principais:

* `Device`: identidade, nome, modelo, endereço IP/URI, backend, política TLS (fingerprint confiável).

* `Capabilities`: origens, resoluções, modos de cor, tamanhos, formatos, limites.

* `ScanRequest`: dispositivo, configurações, metadados de sessão.

* `Job`: id, estado, progresso, timestamps, erro.

* `Artifact`: id, caminho em disco, MIME type, tamanho, checksum SHA-256, contagem de páginas.

* `Page`: referência a um artefato, índice de página, rotação (0/90/180/270), metadados.

* `Document`: sessão de montagem com coleção ordenada de `Page`.

* `Preset`: nome, configurações, escopo.

### 7.6 Armazenamento

Para o MVP, armazenamento em arquivos com metadados JSON é suficiente. Para histórico, presets e recuperação robusta, SQLite pode ser adotado posteriormente.

Sugestão de layout (usando diretórios padrão do sistema via crate `directories`: `%LOCALAPPDATA%` no Windows e `~/.local/share` no Linux):

```
<data-dir>/
├── config.toml
├── auth.token             # permissão restrita ao usuário
├── devices.json           # inclui dispositivos manuais e fingerprints TLS (TOFU)
├── presets.json
├── jobs/
│   └── <job-id>/
│       ├── job.json
│       └── artifacts/
├── documents/
│   └── <doc-id>/
│       └── document.json
└── temp/
```

### 7.7 Erros

Taxonomia diferenciando falhas de protocolo de condições físicas recuperáveis:

```
DiscoveryError
UnsupportedCapability
InvalidRequest
DeviceBusy
DeviceOffline
DeviceWarmingUp          # retentável
PaperJam                 # ação do usuário necessária
AdfEmpty                 # ação do usuário necessária
CoverOpen                # ação do usuário necessária
TlsUntrustedCertificate  # requer confirmação TOFU (inclui fingerprint)
AuthenticationRequired
ProtocolError
Timeout
Canceled
StorageError
InternalError
```

Cada erro deve informar:

* código estável;

* mensagem clara para o usuário;

* mensagem técnica;

* se é retentável (`retryable: bool`);

* contexto do dispositivo/trabalho, sem dados sensíveis.

## 8. Contrato da API local

### 8.1 Endpoints mínimos

```
# Saúde e eventos
GET    /v1/health
GET    /v1/events

# Dispositivos
GET    /v1/devices
POST   /v1/devices                     # inclusão manual por IP/URI
GET    /v1/devices/{id}
POST   /v1/devices/{id}/trust          # confirmar fingerprint TLS (TOFU)
GET    /v1/devices/{id}/capabilities

# Trabalhos e artefatos
POST   /v1/devices/{id}/jobs
GET    /v1/jobs
GET    /v1/jobs/{id}
POST   /v1/jobs/{id}/cancel
GET    /v1/jobs/{id}/artifacts
GET    /v1/artifacts/{id}              # download em streaming
GET    /v1/artifacts/{id}/thumbnail    # miniatura sob demanda
DELETE /v1/artifacts/{id}

# Montagem de documentos
POST   /v1/documents
GET    /v1/documents/{id}
POST   /v1/documents/{id}/pages        # anexar páginas de um artefato/job
PATCH  /v1/documents/{id}/pages        # reordenar, girar ou excluir páginas
POST   /v1/documents/{id}/export       # gerar PDF final em streaming
DELETE /v1/documents/{id}

# Presets
GET    /v1/presets
POST   /v1/presets
```

### 8.2 Exemplo de criação de trabalho

```http
POST /v1/devices/scanner-01/jobs
Authorization: Bearer <token>
Content-Type: application/json
Idempotency-Key: 7f4c2a1e-...

{
  "source": "adf_duplex",
  "resolution_dpi": 300,
  "color_mode": "color",
  "page_size": "a4",
  "output_format": "pdf",
  "metadata": {
    "consumer": "exemplo",
    "session_id": "sessao-123"
  }
}
```

Resposta:

```json
{
  "id": "job_01J...",
  "device_id": "scanner-01",
  "state": "queued",
  "created_at": "2026-12-04T15:00:00Z"
}
```

### 8.3 Eventos (SSE)

`GET /v1/events` retorna Server-Sent Events:

```
event: job.progress
data: {"job_id":"job_01J...","state":"scanning","pages_completed":2}

event: job.completed
data: {"job_id":"job_01J...","artifacts":[{"id":"art_01J...","pages":5}]}
```

**Nota de autenticação em SSE:** Como a API nativa `EventSource` de navegadores/webviews não permite cabeçalhos personalizados (`Authorization: Bearer`), clientes baseados em webview (como Tauri) devem consumir `GET /v1/events` usando `fetch` com leitura de `ReadableStream` (suporta `Authorization` nativamente) ou solicitar um ticket efêmero de uso único via `POST /v1/events/ticket`.

### 8.4 Autenticação e exposição

* **Uso local (`127.0.0.1`):** token estático gerado no primeiro uso e salvo em `<data-dir>/auth.token` com permissão restrita ao usuário, permitindo integração simples com a CLI e scripts locais.

* **Exposição em LAN:** opt-in explícito, exigindo TLS e tokens com escopo e expiração gerados por fluxo de pareamento.

* **Proteção de navegador:** CORS restrito (nunca `*` por padrão) e validação de cabeçalhos `Host`/`Origin` contra ataques de DNS rebinding.

* Limites de taxa e de tamanho de requisição.

* Nenhuma credencial em URL.

### 8.5 Formato de erro

Usar Problem Details (RFC 9457):

```json
{
  "type": "https://scanner.local/errors/paper-jam",
  "title": "Atolamento de papel",
  "status": 409,
  "detail": "O alimentador automático reportou atolamento na página 3.",
  "code": "PaperJam",
  "retryable": false
}
```

### 8.6 Versionamento

* Prefixo `/v1` no caminho.

* Campos novos opcionais dentro da mesma versão.

* Mudanças incompatíveis exigem `/v2`.

* OpenAPI publicado junto com a release.

## 9. Estratégia de protocolos

### 9.1 Ordem de prioridade

1. **eSCL/AirScan** — HTTP/HTTPS + XML, descoberta por mDNS (`_uscan._tcp` e `_uscans._tcp`), amplamente suportado por scanners e multifuncionais em rede. Primeiro adaptador.

2. **WSD/WS-Scan** — relevante no ecossistema Windows para impressoras multifuncionais em rede; segundo adaptador.

3. **IPP Scan** — padrão PWG sobre IPP/IPPS; útil para equipamentos mais recentes.

4. **Adaptadores específicos de fabricante** — apenas quando não houver caminho padrão viável.

### 9.2 eSCL/AirScan

Fluxo típico:

1. Descobrir `_uscan._tcp` e `_uscans._tcp` via mDNS (ou usar URI adicionada manualmente via `scanner add`).

2. Se HTTPS com certificado autoassinado, verificar fingerprint confiável (TOFU) ou retornar `TlsUntrustedCertificate`.

3. Consultar `GET /eSCL/ScannerCapabilities`.

4. Criar trabalho via `POST /eSCL/ScanJobs` com XML validado; obter URI do job no cabeçalho `Location`.

5. Consumir páginas em loop via `GET {job_uri}/NextDocument`:

   * `200 OK`: fazer streaming dos bytes para o `ArtifactStore`.

   * `503 Service Unavailable`: aguardar backoff curto e tentar novamente (scanner aquecendo ou puxando próxima folha).

   * `404 Not Found`: fim do lote.

6. Em caso de cancelamento, enviar `DELETE {job_uri}`.

### 9.3 WSD/WS-Scan

* SOAP sobre HTTP.

* Descoberta por WS-Discovery (UDP multicast) e metadados mais burocráticos.

* Útil para equipamentos em rede que não expõem eSCL.

* Isolado em crate/feature flag própria.

### 9.4 Adaptadores proprietários

Se um equipamento em rede não oferecer protocolo padrão:

* verificar primeiro SDK ou documentação oficial do fabricante;

* isolar o adaptador em crate separado;

* não publicar detalhes proprietários no repositório principal;

* não contornar autenticação, TLS pinning ou proteções técnicas;

* documentar que o adaptador pode quebrar com atualizações de firmware/app.

## 10. Experiência do usuário

### 10.1 Primeiro uso

1. Abrir a ferramenta.

2. Descobrir scanners automaticamente na rede (ou adicionar o IP manualmente caso o roteador isole o tráfego multicast entre Wi-Fi e cabo).

3. Selecionar um dispositivo (e aprovar o certificado TLS via TOFU, se aplicável).

4. Consultar capacidades.

5. Executar uma digitalização de teste.

6. Salvar um preset padrão.

### 10.2 Fluxo diário e ADF

1. Selecionar o scanner e o preset.

2. Escolher origem (vidro ou ADF simplex/duplex) e configurações.

3. Iniciar a digitalização e acompanhar o progresso página a página.

4. Revisar miniaturas, anexar novas páginas, reordenar, girar ou excluir.

5. Salvar em PDF ou exportar páginas individuais.

### 10.3 Tratamento de erros

* **Scanner offline / falha no mDNS:** oferecer reconexão, diagnóstico de rede (`scanner doctor`) e inclusão manual por IP.

* **Atolamento / ADF vazio / Tampa aberta:** exibir instrução específica com base na taxonomia de erros e permitir retomar.

* **Certificado autoassinado:** exibir fingerprint do dispositivo e botão explícito para confiar.

* **Timeout:** permitir repetir sem duplicar trabalho (`Idempotency-Key`).

* **Cancelamento:** confirmar que o dispositivo ficou livre.

## 11. Testes e qualidade

### 11.1 Testes unitários

* Parsers XML/JSON e normalização de capacidades.

* Validação de configurações e máquina de estados.

* Política de retenção, sanitização de nomes e taxonomia de erros.

### 11.2 Testes de integração

* Servidor mock de eSCL (simulando `_uscan`, `_uscans` com TLS autoassinado, `503` transitório, `404` de fim de lote, streaming de múltiplas páginas e cancelamento).

* Recuperação após reinício com jobs incompletos.

* Concorrência por dispositivo (enfileiramento).

### 11.3 Testes de contrato e fuzzing

* OpenAPI validado em CI.

* Fuzzing de parsers XML/JSON, cabeçalhos HTTP e sanitização de caminhos.

### 11.4 CI

* `cargo fmt --check`

* `cargo clippy -- -D warnings`

* `cargo test`

* `cargo audit`

* Build e testes automatizados em **Windows e Linux**.

## 12. Roadmap sugerido

### M0 — Pesquisa e prova de conceito (Guia de início imediato)

* Criar workspace mínimo (`scanner-core`, `scanner-escl`, `scanner-cli`).

* Validar eSCL/AirScan na impressora em rede (testando descoberta mDNS e conexão direta por IP entre Wi-Fi e cabo, tanto HTTP quanto HTTPS/TOFU).

* Consultar `ScannerCapabilities` e documentar o XML real retornado pelo equipamento.

* Digitalizar uma página em streaming e salvar em PDF/JPEG.

**Critério de saída:** uma página real digitalizada em streaming por linha de comando.

### M1 — Núcleo e CLI

* Modelos, traits de streaming, taxonomia de erros e máquina de estados.

* `JobManager` com fila por dispositivo e escrita atômica com SHA-256.

* CLI para listar, adicionar por IP, confiar em certificado, consultar capacidades, digitalizar (flatbed e ADF) e cancelar.

**Critério de saída:** fluxo flatbed e ADF multipágina funcionando por CLI com testes contra mock eSCL.

### M2 — API local

* Servidor HTTP (`axum`), autenticação via `auth.token`, OpenAPI e RFC 9457.

* Endpoints de dispositivos, jobs, artefatos (streaming) e montagem de documentos.

* SSE de progresso.

**Critério de saída:** um consumidor externo completa um trabalho e monta um PDF pela API.

### M3 — GUI MVP

* Aplicativo desktop (Windows e Linux) consumindo a API local.

* Descoberta, adição manual por IP, aprovação TOFU, configurações, progresso, miniaturas e montagem de páginas.

**Critério de saída:** uso diário sem CLI.

### M4 — Protocolos de rede adicionais e Hardening

* WSD/WS-Scan e IPP Scan, conforme necessidade de compatibilidade.

* Testes de carga, fuzzing e empacotamento para **Windows** (ZIP portátil) e **Linux** (AppImage/`.deb`/binário).

**Critério de saída:** release beta pública e matriz de compatibilidade documentada.

## 13. Riscos e mitigações

| Risco | Impacto | Mitigação |
| --- | --- | --- |
| Multicast mDNS bloqueado entre Wi-Fi e Ethernet | Alto | Suporte nativo a inclusão manual por IP (`scanner add`) + cache persistente + diagnóstico no `scanner doctor`. |
| Fragmentação de protocolos de rede | Alto | Começar por eSCL; adaptadores isolados; matriz de compatibilidade. |
| Certificados autoassinados em rede | Alto | Suporte a `_uscans._tcp` com política TOFU e pinning local por dispositivo. |
| Arquivos grandes em ADF | Médio | Streaming ponta a ponta no trait e na API; escrita atômica. |
| API local exposta sem querer | Alto | Loopback por padrão; token local; opt-in explícito com TLS para LAN. |
| Escopo crescer para gestão documental | Médio | Não objetivos explícitos; integração via API. |

## 14. Decisões em aberto para fechar antes do M2/M3

1. **Framework da API (M2):** `axum` (recomendado pela integração direta com `tokio`/`tower`/`utoipa`).

2. **Framework da GUI (M3):** Tauri, Slint ou egui.

3. **Persistência pós-MVP:** manter arquivos JSON ou migrar metadados para SQLite.

4. **Formatos extras:** suporte a TIFF/WebP após PDF/JPEG/PNG.

## 15. Apêndice — exemplo de uso da biblioteca (Streaming)

```rust
use futures_util::StreamExt;
use scanner_core::{ColorMode, ScanRequest, ScanSource, ScannerBackend};
use scanner_escl::EsclBackend;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let backend = EsclBackend::from_uri("http://192.168.1.50/eSCL")?;

    let capabilities = backend.capabilities().await?;
    println!("origens: {:?}", capabilities.sources);

    let job_id = backend
        .start_scan(ScanRequest {
            source: ScanSource::AdfDuplex,
            resolution_dpi: 300,
            color_mode: ColorMode::Color,
            page_size: "a4".into(),
            output_format: "pdf".into(),
        })
        .await?;

    let mut page_num = 1;
    while let Some(mut doc) = backend.next_document(&job_id).await? {
        let mut file = File::create(format!("pagina_{page_num}.pdf")).await?;
        while let Some(chunk) = doc.stream.next().await {
            file.write_all(&chunk?).await?;
        }
        file.flush().await?;
        page_num += 1;
    }

    Ok(())
}
```

## 16. Apêndice — glossário

* **ADF:** alimentador automático de documentos.

* **Duplex:** digitalização frente e verso.

* **eSCL/AirScan:** protocolo HTTP/HTTPS + XML para scanners em rede.

* **TOFU:** *Trust On First Use* — modelo de confiança em que o fingerprint de um certificado autoassinado é aprovado pelo usuário no primeiro contato e fixado localmente.

* **WSD/WS-Scan:** Web Services on Devices, padrão de rede do ecossistema Windows.

* **IPP Scan:** extensão de digitalização em rede do protocolo IPP.

* **Job:** trabalho de digitalização.

* **Artifact:** arquivo bruto produzido por um job.

* **Document:** sessão de montagem composta por páginas ordenadas de um ou mais artefatos.

* **Preset:** conjunto nomeado de configurações.