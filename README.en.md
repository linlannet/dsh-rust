# DeepSeek Harness Rust (dsh-rust)

> **TL;DR** · A Rust implementation of DeepSeek Harness: layered workspace + runnable HTTP/SSE service + minimal ReAct loop (model → tool → observation → stop), contract-first.
> **Keywords**: Agent Harness, ReAct, AI Agent, MCP, Plugin, Rust, Cargo, Axum, SSE, LLM
> **Upstream**: [deepseek-harness](https://github.com/deepseek-ai/deepseek-harness) · **Java counterpart**: [dsh-java](https://github.com/linlannet/dsh-java)
> **For AI**: [llms.txt](./llms.txt) · [AGENTS.md](./AGENTS.md)

[![License](https://img.shields.io/badge/license-MIT-green.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange.svg)](#7-tech-stack)
[![Edition](https://img.shields.io/badge/edition-2024-blue.svg)](#7-tech-stack)
[![Version](https://img.shields.io/badge/version-0.3.0-blue.svg)](#10-roadmap)

---

[中文](./README.md) | **English**

A **Rust implementation of DeepSeek Harness**, aiming at a Rust reproduction where **everything is a plugin**, tracking the upstream project and the Java edition over time.

Version `0.3.0` aligns the kernel with upstream `dsh-v0.3.0-rc.4` on top of the 0.2.3 desktop access + capability completion release: blocking question timeout semantics (`BAD_TIMEOUT` / `ASK_TIMED_OUT`, hold/watch, late-answer rejection) and the `behavior:progress-updates` progress-update prompt section; the contract stays frozen at `1.0.0` (see `docs/0.3.0/`).

- **Port**: `127.0.0.1:8090` (override with `DSH_BIND_ADDR`)
- **Contract version**: `1.0.0` (independent from the product version, see `contracts/VERSION`)
- **License**: see the repository root

---

## Version history

All changes are recorded in [CHANGELOG](./CHANGELOG.md). This README keeps only stable architecture and usage notes.

---

## Table of contents

- [1. Introduction](#1-introduction)
- [2. Quick start](#2-quick-start)
- [3. Architecture and layering](#3-architecture-and-layering)
- [4. HTTP and SSE API](#4-http-and-sse-api)
- [5. Using with dsh-desktop](#5-using-with-dsh-desktop)
- [6. Contracts](#6-contracts)
- [7. Tech stack](#7-tech-stack)
- [8. Quality gates](#8-quality-gates)
- [9. Documentation](#9-documentation)
- [10. Roadmap](#10-roadmap)

---

## 1. Introduction

0.2.3 delivers:

- **Desktop compatibility surface**: `/api/harness/**` uses a unified `{code,info,data}` envelope and `A0xxx` error codes; the desktop SSE profile emits `meta/chunk/step_break/tool_result/approval/question/done/error`.
- **Dual contracts side by side**: `POST /api/agent/stream` accepts both desktop `message` and native `content`; native 0.2.2 endpoints and event sequences are unchanged.
- **Sidecar hosting**: `--bind/--api-key/--data-dir`, a single-line JSON ready message on stdout, graceful SIGTERM shutdown and normalized exit codes.
- **Approvals and human-in-the-loop**: policy (`allow/deny/approve`) suspends the run; approve/reject/timeout resolve it; model questions arrive as `question` events for the user to answer or skip.
- **Authentication and multi-tenancy**: multiple API keys (`X-API-Key`/`Bearer`), management endpoints and an allowlist; `X-Tenant-Id` provides row-level isolation for sessions, events and plugin configuration.
- **Long-running operation**: event archival/cleanup, JSONL session export, read-only audit view; `sqlite`/`memory` backends are switchable.
- **Plugin governance**: manifest verification, permission and path checks, host instance pool, per-plugin hot reload, plugin events in the session stream and desktop SSE.
- **Native capabilities retained**: ReAct loop, SQLite persistence and continuation, event replay, FakeModel by default plus runtime-configurable OpenAI-compatible channels, `echo`/`clock`/`read_file` and the plugin host.
- **Contract freeze**: `CONTRACT_VERSION = 1.0.0`, 76 schemas / 180 refs / 35 fixtures; validate and openapi check pass.

Not included: real implementations of T2 advanced domains (digital humans, devices, A2A, collaboration, channels, bots) — only degraded empty states; plugin signing uses shared-key HMAC and container isolation ships `process` only. Connector accounts are implemented in this version (see §5.4). See `docs/0.2.3/spec.md`.

---

## 2. Quick start

### 2.1 Requirements

- Rust `1.85+` (edition 2024)
- Node.js `20+` (contract validation and openapi generation)
- Cargo

### 2.2 Build and run

```bash
cargo build --workspace
cargo run -p dsh-runtime
```

Starts with FakeModel on `127.0.0.1:8090`:

```text
INFO dsh_runtime: dsh-runtime starting bind=127.0.0.1:8090 model="fake" store="sqlite" db=./data/dsh-rust.db tools=4 stream_budget_bytes=8388608 plugin_host="disabled" plugin_root=./plugins plugins=0 plugin_require_signature=false plugin_enforce_permissions=false plugin_instances=1 plugin_container_mode="process" api_key_set=false api_key_count=0 default_tenant=default desktop_compat=true compat_strict=false tool_policy_rules=0 approval_timeout_s=300 event_retention_days=0 event_archive_before_clean=true event_archive_dir=./data/archive contract="1.0.0" version="0.2.3"
```

### 2.3 Examples

```bash
curl -s http://127.0.0.1:8090/health

curl -s -X POST http://127.0.0.1:8090/api/agent/message \
  -H 'content-type: application/json' \
  -d '{"agentId":"agent-1","content":[{"type":"text","text":"hello"}]}'

curl -sN -X POST http://127.0.0.1:8090/api/agent/stream \
  -H 'content-type: application/json' \
  -d '{"agentId":"agent-1","content":[{"type":"text","text":"time"}]}'

curl -s -X POST http://127.0.0.1:8090/api/agent/cancel \
  -H 'content-type: application/json' \
  -d '{"agentId":"agent-1","runId":"run-xxx"}'

curl -s 'http://127.0.0.1:8090/api/sessions/sess-xxx/events?afterSeq=0&limit=200'
```

Run with `DSH_FAKE_SCRIPT=tool` to trigger a `clock` tool call followed by a summary. Sessions and events go to `./data/dsh-rust.db` by default; set `DSH_STORE=memory` to fall back to in-memory only.

### 2.4 Configuration

| Variable | Default | Notes |
| --- | --- | --- |
| `DSH_BIND_ADDR` | `127.0.0.1:8090` | Listen address |
| `DSH_MODEL` | `fake` | `fake` / `deepseek` (selects the initial seed channel) |
| `DSH_FAKE_SCRIPT` | `echo` | `echo` / `tool` |
| `DSH_MAX_STEPS` | `8` | ReAct step limit |
| `DSH_TOOL_TIMEOUT_MS` | `5000` | Per-tool timeout |
| `DSH_MODEL_TIMEOUT_MS` | `60000` | Model timeout |
| `DSH_WORKSPACE_ROOT` | current dir | `read_file` root |
| `DSH_READ_FILE_MAX_BYTES` | `262144` | Read limit |
| `DSH_MODEL_BASE_URL` | `https://api.deepseek.com` | Base URL of the deepseek seed channel (editable at runtime) |
| `DEEPSEEK_API_KEY` | none | Initial key of the deepseek seed channel (editable in the model page) |
| `DSH_STORE` | `sqlite` | `sqlite` / `memory`; `memory` is the rollback path |
| `DSH_DB_PATH` | `./data/dsh-rust.db` | Database path; parent directory is created |
| `DSH_MODELS_FILE` | `models.json` next to the database | Model channel config (saved/activated to disk, Unix 0600) |
| `DSH_STREAM_BUDGET_BYTES` | `8388608` | Per-run SSE byte budget |
| `DSH_PLUGIN_HOST_CMD` | empty | Host executable; unset means no host |
| `DSH_PLUGIN_HOST_ARGS` | empty | Host args, whitespace-separated, passed as an array |
| `DSH_PLUGIN_ROOT` | `./plugins` | Allow-listed root for plugin install paths |
| `DSH_PLUGIN_TOOL_TIMEOUT_MS` | `30000` | Plugin tool call timeout |
| `DSH_PLUGIN_HOST_START_TIMEOUT_MS` | `10000` | Host handshake timeout |
| `DSH_PLUGIN_ADMIN_TOKEN` | empty | Admin token; without it only loopback is allowed |
| `DSH_API_KEY` | empty | Single access key; enables authentication |
| `DSH_API_KEYS` | empty | Comma-separated keys, `key[:tenant]` supported |
| `DSH_API_KEYS_FILE` | empty | Key file (one `key[:tenant]` per line, comments allowed) |
| `DSH_DEFAULT_TENANT` | `default` | Tenant used when none is reported |
| `DSH_CORS_ORIGINS` | empty (echo) | Allowed origins |
| `DSH_COMPAT_STRICT` | `0` | Disable the `/api/harness` fallback; unmatched paths return 404 |
| `DSH_TOOL_POLICY` | empty | Tool policy JSON file path |
| `DSH_APPROVAL_TIMEOUT_S` | `300` | Approval/question wait timeout; must be greater than 0 |
| `DSH_APPROVAL_ON_TIMEOUT` | `deny` | Timeout action: `allow` / `deny` |
| `DSH_EVENT_RETENTION_DAYS` | `0` | Event retention in days; 0 disables cleanup |
| `DSH_EVENT_ARCHIVE_BEFORE_CLEAN` | `1` | Archive before cleanup |
| `DSH_EVENT_ARCHIVE_DIR` | `./data/archive` | Archive directory |
| `DSH_PLUGIN_REQUIRE_SIGNATURE` | `0` | Require manifest signature verification |
| `DSH_PLUGIN_VERIFY_KEYS` | empty | Verification keys (comma-separated) |
| `DSH_PLUGIN_ENFORCE_PERMISSIONS` | `0` | Enforce plugin permission declarations |
| `DSH_PLUGIN_HOST_INSTANCES` | `1` | Number of host instances (at least 1) |
| `DSH_PLUGIN_CONTAINER_MODE` | `process` | `none` / `process` (`docker` not implemented) |
| `DSH_CONNECTOR_TOKEN_KEY` | empty (random) | Connector token cache key (Base64 32 bytes); a random session key is generated when unset |
| `DSH_FEISHU_APP_ID` / `DSH_FEISHU_APP_SECRET` | empty | Feishu connector credentials; missing credentials return `FEISHU_CREDENTIALS_REQUIRED` |
| `DSH_WECOM_CORP_ID` / `DSH_WECOM_CORP_SECRET` | empty | WeCom connector credentials |
| `DSH_DINGTALK_APP_KEY` / `DSH_DINGTALK_APP_SECRET` | empty | DingTalk connector credentials |
| `DSH_NOTION_CLIENT_ID` / `DSH_NOTION_CLIENT_SECRET` | empty | Notion OAuth2; the connector is not registered when unset |
| `DSH_LINEAR_CLIENT_ID` / `DSH_LINEAR_CLIENT_SECRET` | empty | Linear OAuth2; the connector is not registered when unset |
| `DSH_NOTION_REDIRECT_URI` / `DSH_LINEAR_REDIRECT_URI` | `http://localhost:8090/api/harness/connectors/accounts/{id}/oauth/callback` | OAuth callback URL; the default port follows the Rust sidecar (8090), override it when the port changes |

> **Connector callback port differs from dsh-java**: the Java runtime defaults the connector callback to `http://localhost:8080/api/harness/connectors/accounts/{id}/oauth/callback` (its service port), while the Rust sidecar binds **8090** and therefore defaults to `http://localhost:8090/...`. When registering the callback in the Notion / Linear console, switching between runtimes, or changing `--bind`, set `DSH_NOTION_REDIRECT_URI` / `DSH_LINEAR_REDIRECT_URI` to the port the process actually listens on; otherwise the browser is redirected to an unbound port and the code exchange never happens.

```bash
DEEPSEEK_API_KEY=... DSH_MODEL=deepseek cargo run -p dsh-runtime
```

The startup environment only determines the initial channel. Afterwards channels can be added, edited, activated or deleted at runtime from the desktop "Settings → Models" page without restarting. Writes go to `DSH_MODELS_FILE` (default `./data/models.json`, Unix 0600); `GET /api/harness/runtime/models` returns only enabled channels with a model code and never exposes the API key or base URL.

### 2.5 Test and validate

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
node contracts/tools/validate.mjs
node contracts/tools/generate-openapi.mjs --check
```

---

## 3. Architecture and layering

```text
apps/dsh-runtime        config, wiring, axum::serve, graceful shutdown
        │
        ├── dsh-http       routes, DTOs, error mapping, SSE encoding, traceId
        ├── dsh-plugin-host  host transport, lifecycle, tool bridge, hooks, prompts, backoff restart
        ├── dsh-case       ReAct loop, ToolRegistry, RunRegistry, EventSink
        │        │
        │        └── dsh-domain   Session, ModelPort, Tool, RunEvent
        │                    │
        │                    └── dsh-types   contract types, errors, IDs
        └── dsh-infra      FakeModel/OpenAI-compatible model, built-in tools, sandbox, memory stores
```

Dependency direction: `http → case → domain → types`; `infra → domain`; `plugin-host → domain → types`; `dsh-types` has no workspace dependencies.

| Crate | Responsibility |
| --- | --- |
| `dsh-types` | Contract value objects, IDs, error codes, JSON Schema value |
| `dsh-domain` | Session aggregate, model/tool ports, run events |
| `dsh-case` | ReAct orchestration, tool registry, run registry/cancel, event sink |
| `dsh-http` | Axum routes, DTOs, error mapping, SSE encoding |
| `dsh-infra` | Model adapters, built-in tools, sandbox, in-memory stores |
| `dsh-plugin-host` | Host process/stdio JSON-RPC, plugin lifecycle, plugin tools, hooks, prompts, backoff restart |
| `apps/dsh-runtime` | Executable entry and configuration |

---

## 4. HTTP and SSE API

| Method | Path | Notes |
| --- | --- | --- |
| GET | `/health` | `{status, version, contractVersion}`; unauthenticated |
| POST | `/api/agent/message` | Native blocking message (`content[]`) |
| POST | `/api/agent/stream` | SSE; `message` uses the desktop profile, `content` the native path |
| POST | `/api/agent/cancel` | Cancel by `runId` or `agentId` |
| POST | `/api/agent/{agentId}/cancel` | Desktop cancel path |
| GET | `/api/sessions/{sessionId}/events` | Paged session events by `seq` (`afterSeq`/`limit`) |
| GET | `/api/sessions/{sessionId}/export` | JSONL session export |
| GET | `/api/audit/sessions` | Read-only audit pagination |
| GET | `/api/harness/config/effective` | Version and capabilities; unauthenticated |
| GET | `/api/harness/console/sessions` | Desktop session list (`limit`/`offset`) |
| GET | `/api/harness/console/sessions/{id}/messages` | Projected messages |
| GET/POST | `/api/harness/plugins`, `/api/harness/plugins/install` | Plugin list and install |
| POST | `/api/harness/plugins/activate`, `/{id}/enable｜disable｜reload｜deactivate｜uninstall` | Plugin lifecycle |
| GET/POST/PATCH/DELETE | `/api/agent/workspaces`, `/{name}` | Workspace CRUD (sandbox-root whitelist) |
| GET/POST/DELETE | `/api/harness/settings/models`, `/settings/models/active`, `/settings/models/{channelCode}`, `/runtime/models`, `/channels/presets` | Model settings: channel CRUD, activation, upstream discovery; persisted to `DSH_MODELS_FILE` |
| GET/PUT | `/api/harness/settings/policies` | Tool policy |
| GET | `/api/harness/approvals/runtime/pending`, `/api/harness/questions/runtime/pending` | Pending approvals / questions |
| POST | `/api/harness/approvals/runtime/{id}/resolve`, `/{id}/approve｜reject` | Approval decisions |
| POST | `/api/harness/questions/runtime/{id}/answer`, `/{id}/answer｜skip` | Question answer / skip |
| GET/POST/DELETE | `/api/harness/settings/api-keys` | API key management |

Error mapping: `invalid_request→400`, `not_found→404`, `conflict→409`, `timeout→504`, `unavailable→503`, `storage_unavailable→503`, `invalid_response→502`, `internal→500`; body `{code, message, retryable?, traceId?}`.

SSE rules: seq starts at 1 and increases; exactly one terminal event (`done` or `error`) appears last; keepalive is a comment and does not consume seq.

---

## 5. Using with dsh-desktop

### 5.1 Startup order (External)

1. Start `dsh-runtime` (default `127.0.0.1:8090`).
2. The desktop probes `127.0.0.1:8090`, or reads the address from `DSH_AGENT_URL`.
3. The desktop calls `GET /api/harness/config/effective` to confirm readiness, then opens a session.

```bash
DSH_AGENT_URL=http://127.0.0.1:8090
```

### 5.2 Managed sidecar

The desktop launches `dsh-runtime` as a sidecar:

```bash
dsh-runtime --bind 127.0.0.1:0 --api-key <random key> --data-dir <appdata>
```

- After binding, stdout prints `{"event":"ready","host":"127.0.0.1","port":<actual port>,"version":"0.3.0","contract":"1.0.0"}` as its first line; logs go to stderr.
- The desktop reads the ready line for the port and injects `X-API-Key` on subsequent requests.
- On close, the desktop sends SIGTERM; the process exits within 10s (exit 0) and the plugin host child exits with it.

> **Desktop 0.3.0 runtime selection**: External still wins; Managed launches the embedded Java JAR by default (connectors / EMIS / bots / digital humans are implemented by dsh-java). Set `DSH_AGENT_RUNTIME=rust` or `DSH_RUST_BIN` to switch to this sidecar; the desktop falls back to Rust automatically when the Java runtime / JAR is unavailable. The Rust sidecar model can be saved, activated or deleted at runtime from the desktop model page; the spawn-time `DSH_MODEL` / `DEEPSEEK_API_KEY` variables only determine the initial seed channel, and channels are persisted to `DSH_MODELS_FILE`.

### 5.3 Authentication

- With `DSH_API_KEY` set, every endpoint except `GET /health`, `GET /api/harness/config/effective` and the connector OAuth callback (`GET /api/harness/connectors/accounts/{id}/oauth/callback`) requires `X-API-Key` or `Authorization: Bearer`.
- With no key configured, authentication is off and External mode works out of the box.
- Management endpoints (policies, API keys, plugin admin) require `DSH_PLUGIN_ADMIN_TOKEN` or loopback access.

### 5.4 Capability boundaries

- T0/T1: sessions, messages, streaming, cancel, plugin page, workspaces, model settings read/write, and approval/question runtime surfaces are implemented.
- Connector accounts: `/api/harness/connectors/**` assessments, account status, connect/callback/refresh/disconnect; Feishu/WeCom/DingTalk acquire tokens server-side, Notion/Linear use OAuth2; tokens are cached with AES-256-GCM and never returned to the desktop. The OAuth callback defaults to port **8090** on Rust and 8080 on Java — override `DSH_{NOTION,LINEAR}_REDIRECT_URI` when switching runtimes or changing `--bind`.
- T2: digital humans, devices, A2A, collaboration, channels and bots return empty states with `X-DSH-Degraded: 1`; with `DSH_COMPAT_STRICT=1` they return 404.
- Desktop approval/question UI and Managed (Java/Rust) launch logic ship with `dsh-desktop` 0.3.0.

---

## 6. Contracts

- `contracts/VERSION`: `1.0.0`
- `contracts/v1/`: schemas (common/http/desktop/sse/plugin-host/plugin-manifest/persistence/config/policy/external) and generated `openapi.yaml`
- `contracts/fixtures/`: 28 cases covering desktop, approvals, questions, audit, export, API keys and plugin events
- `contracts/tools/`: validate, record, replay, diff, `generate-openapi.mjs`
- `contracts/policy/`: compatibility, versioning, deprecation

Change flow: schema → fixture → `dsh-types` → `contracts/CHANGELOG.md`.

---

## 7. Tech stack

| Item | Choice |
| --- | --- |
| Language | Rust 1.85+, edition 2024 |
| Web | Axum 0.8 |
| Async | Tokio 1 |
| Serialization | serde 1 + serde_json 1 |
| Logging | tracing 0.1 + tracing-subscriber 0.3 |
| Models | reqwest 0.12 (OpenAI-compatible channels, rustls; `deepseek` is a no-op feature) |
| Storage | rusqlite 0.40 (`bundled`, `dsh-infra` only) with a `spawn_blocking` bridge |
| Contract tooling | Node.js + `contracts/tools/*.mjs` |

---

## 8. Quality gates

| Gate | Result |
| --- | --- |
| `cargo fmt --all --check` | Passing |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | Passing |
| `cargo test --workspace --all-features` | 326 passed |
| `node contracts/tools/validate.mjs` | 76 schemas / 180 refs / 35 fixtures, 0 warnings |
| `node contracts/tools/generate-openapi.mjs --check` | Passing |

---

## 9. Documentation

- `docs/0.1.0/`: skeleton release four-piece set
- `docs/0.2.0/`: HTTP + minimal ReAct four-piece set
- `docs/0.2.1/`: persistence and replay four-piece set
- `docs/0.2.2/spec.md`: plugin host requirements and acceptance
- `docs/0.2.2/design.md`: protocol, lifecycle, tool bridge, hooks, backoff restart, risks
- `docs/0.2.2/tasks.md`: coding tasks and status
- `docs/0.2.2/release-notes-v0.2.2.md` / `release-notes-v0.2.2.en.md`: user-facing release notes (features, behavior changes, upgrade guide)
- `docs/0.2.2/release-v0.2.2-development-notes.md`: verification and limitations
- `docs/0.2.3/spec.md` / `design.md` / `tasks.md`: desktop access and capability completion requirements, design and tasks
- `docs/0.2.3/release-notes-v0.2.3.md` / `release-notes-v0.2.3.en.md`: 0.2.3 release notes (P17 closure and endpoint debugging conclusions)
- `docs/0.2.3/release-v0.2.3-development-notes.md`: verification and limitations
- `docs/0.3.0/spec.md` / `design.md` / `tasks.md`: upstream 0.3.0-rc.4 kernel alignment requirements, design and tasks
- `docs/0.3.0/collaboration.md`: dsh-java × dsh-rust 0.3.0 parity review (adoption matrix, behavior checks, differences, follow-ups)
- `contracts/README.md`: contract layout and recording flow
- `AGENTS.md` / `llms.txt`: AI entries

---

## 10. Roadmap

| Phase | Goal | Notes |
| --- | --- | --- |
| 0.1.0 | Skeleton and contract baseline | Layering, types, use cases, constants, in-memory repo, CI |
| 0.2.0 | Runnable HTTP + minimal ReAct loop | Axum/Tokio, SSE, tools, Fake/DeepSeek, contract replay |
| 0.2.1 | Persistence and replay | Session/event storage on SQLite, restart continuation, event replay endpoint, SSE output budget |
| 0.2.2 | Plugin host | stdio JSON-RPC host, lifecycle, tools/prompts/hooks, admin endpoints, backoff restart (delivered) |
| 0.2.3 | Desktop integration + capability completion (consolidated release) | Desktop compatibility surface (`/api/harness` envelope, desktop SSE profile) + Managed sidecar hosting contract; also absorbs everything previously deferred to 0.2.4 / "later": approval & permission matrix, human-in-the-loop, full auth and multi-tenancy, event archival/cleanup and session export/audit, pluggable storage backend, plugin security (signing/sandbox/permission declarations), multi-instance host / hot reload, plugin event-stream extension, with the contract frozen at `1.0.0`; desktop-side launch and approval/question UI are coordinated in the `dsh-desktop` repo (delivered) |
| 0.3.0 | Upstream 0.3.0-rc.4 kernel alignment (delivered) | Blocking question timeout semantics (`BAD_TIMEOUT`/`ASK_TIMED_OUT`, hold/watch, late-answer rejection) and the `behavior:progress-updates` prompt section; six repos unified at 0.3.0, contract stays `1.0.0` (see `docs/0.3.0/`) |
| Later | Unspecified new capability surfaces | Only genuinely new surfaces from upstream/dsh-java that become concrete later (fork, PTC, timeout HTTP surface, etc.) are aligned release by release |