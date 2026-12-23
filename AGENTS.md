# AGENTS.md — dsh-rust

## Project
Rust 2024 (1.85+) **Agent Harness**: contract-first Cargo workspace with runnable HTTP/SSE, a minimal ReAct loop (model → tool → observation), built-in tools, SQLite-backed sessions/event logs, an optional stdio JSON-RPC plugin host and a `/api/harness/**` desktop compatibility surface. Version 0.3.0; contract version 1.0.0.

## Layout
- `crates/dsh-types` — contract value objects, IDs, `Error`/`ErrorCode`, `SessionEvent`, timestamps
- `crates/dsh-domain` — `Session`, `ModelPort`, `Tool`, `RunEvent`/`RunStatus`, `EventLog` port; depends on `dsh-types` only
- `crates/dsh-case` — `AgentService` (ReAct + event log), `ToolRegistry`, `RunRegistry`, `EventSink`, blocking bridge
- `crates/dsh-http` — Axum routes, DTOs, error mapping, SSE encoding (byte budget), `/api/harness` desktop compat (envelope, CORS, auth, approvals/questions, workspaces, settings, audit), `serve`
- `crates/dsh-plugin-host` — host process/stdio JSON-RPC, plugin lifecycle/security/instance pool, plugin tools, `ToolHook` bridge, prompt set, hot reload, backoff supervisor; depends on `dsh-domain` + `dsh-types` only
- `crates/dsh-infra` — FakeModel, OpenAI-compatible model adapter + model config store, tools, file sandbox, pluggable storage backends (sqlite/memory), event maintenance, connector providers (Feishu/WeCom/DingTalk/Notion/Linear) and the AES-256-GCM token cache
- `apps/dsh-runtime` — config, wiring, startup logging, graceful shutdown
- `contracts/` — `v1` schemas/openapi, fixtures, policy and tooling (single source of truth)

Dependency direction: `http -> case -> domain -> types`; `infra -> domain`; `plugin-host -> domain` only. `dsh-domain` must not depend on axum/tokio/rusqlite; `dsh-types` must not depend on other workspace crates; `rusqlite` stays inside `dsh-infra`; `plugin-host` must never depend on `case`/`http`. `aes-gcm`/`base64` are the only third-party additions (`dsh-infra` only) and exist solely for connector token encryption.

## Build & Test
- Build: `cargo build --workspace`
- Build all features: `cargo check --workspace --all-features`
- Test: `cargo test --workspace --all-features`
- Single crate: `cargo test -p dsh-case`
- Format: `cargo fmt --all --check`
- Lint: `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- Run: `cargo run -p dsh-runtime` (default `127.0.0.1:8090`, FakeModel)
- Contracts: `node contracts/tools/validate.mjs`
- OpenAPI: `node contracts/tools/generate-openapi.mjs --check`

## Conventions
- Rust edition 2024; MSRV 1.85; `rustfmt` defaults
- Errors flow through `dsh_types::{Error, ErrorCode}`; do not invent per-crate error enums
- Tools are synchronous `Tool` impls; `dsh-case` runs them via `spawn_blocking` + `tokio::time::timeout`
- SSE semantics follow `contracts/v1/sse/catalog.md`: increasing `seq`, exactly one terminal event last, keepalive excluded from seq
- Desktop compatibility conventions:
  - `/api/harness/**` uses the `{code,info,data}` envelope (`code=00000`, `info=ok`); native `/api/agent/*`, `/api/sessions/*`, `/health` never use it
  - `POST /api/agent/stream` routes by body: `message` → desktop SSE profile, `content` → native `sse::encode`; native event names/order stay frozen
  - Desktop stream identity is `sessionId = agentId`: the first turn creates the session, later turns reuse it
  - `approval`, `question`, `plugin_lifecycle`, `plugin_tool_call` are desktop-profile events; never emit them on the native stream
  - Unmatched `/api/harness/*` returns an empty payload plus `X-DSH-Degraded: 1`; `DSH_COMPAT_STRICT=1` makes it 404
  - CORS is hand-written and must allow `GET/POST/PUT/PATCH/DELETE/OPTIONS` (desktop workspace rename uses PATCH)
  - Connector endpoints (`/api/harness/connectors/**`) are a real surface: state machine in `dsh-domain::connector`, providers in `dsh-infra::connector`; never return or log tokens, and keep the OAuth callback in the auth-exempt allowlist
- Authentication and tenant conventions:
  - `DSH_API_KEY` unset means authentication is off (0.2.2 behavior); when set, accept `X-API-Key` and `Authorization: Bearer`
  - Unauthenticated allowlist is exactly `GET /health` and `GET /api/harness/config/effective`
  - Resolve the tenant from `X-Tenant-Id` (default `DSH_DEFAULT_TENANT`); every repository read/write must filter by tenant
  - Never log raw keys; API-key responses expose only masked hints and fingerprints
- Contract changes: schema + fixture first, then `dsh-types`, then `contracts/CHANGELOG.md`; regenerate openapi
- New third-party dependency must be recorded in the current version's `docs/<version>/design.md` §4.1 before use
- Plugin host conventions:
  - Protocol: newline-delimited JSON-RPC 2.0 over stdio, `protocolVersion` `dsh-plugin-host/1`; method names in `contracts/v1/plugin-host/` are frozen since 0.2.2
  - Host tools always register as `plugin__{pluginId}__{toolName}`; collisions are skipped with a warning
  - `Tool::call_async` defaults to `None`; only plugin tools override it. Never move built-in tools off the sync path
  - Hook failures, timeouts (2s) and host outages fail open (`allow`); `deny` short-circuits to `conflict`
  - Plugin system prompts are injected into the model request only, never persisted into session messages
  - `DSH_PLUGIN_HOST_CMD` unset = plugin support disabled (the rollback switch); `sourcePath` must stay under `DSH_PLUGIN_ROOT`
  - `DSH_PLUGIN_REQUIRE_SIGNATURE` / `DSH_PLUGIN_VERIFY_KEYS` use shared-key HMAC-SHA256; rejected manifests stay `failed`
  - `DSH_PLUGIN_HOST_INSTANCES` routes plugins to instances by stable hash; `DSH_PLUGIN_CONTAINER_MODE` only ships `process`
  - `POST /api/harness/plugins/{id}/reload` must not restart the host or disturb other plugins' in-flight calls
  - Never log `DSH_PLUGIN_ADMIN_TOKEN`, host args or plugin source contents
- Persistence conventions:
  - DB path comes from `DSH_DB_PATH` (default `./data/dsh-rust.db`); `DSH_STORE=memory` is the rollback path
  - Model channel config lives in `DSH_MODELS_FILE` (default `models.json` next to the database), written atomically with Unix mode 0600; `apiKeyRef` is a plaintext key, so never log it or expose it via `runtime/models`
  - `ModelRuntime` implements `ModelPort`; activation applies to the next step (no run-level lock). Startup env (`DSH_MODEL`/`DEEPSEEK_API_KEY`) only seeds the first channel; runtime writes must go through `ModelRuntime`, never directly to the store
  - Tenant, event archival and cleanup logic live behind the storage ports; new backends implement the same traits
  - DDL lives only in `contracts/v1/persistence/migrations/`; never inline CREATE TABLE in Rust
  - Never bypass `EventLog`: writes go through `append`/`append_many`, reads through `list_after`; raw SQL only inside `dsh-infra`
  - Session/event ports stay synchronous; bridge with `crate::blocking::block_on_store` (`spawn_blocking`), never `block_in_place`
  - `rusqlite` must stay pinned to `0.40` (0.43 needs rustc 1.89, above MSRV 1.85)
- Docs are Chinese by default; keep `README.md` and `README.en.md` in sync

## Do Not
- Do not change SSE event names, ordering or terminal semantics without updating contracts and fixtures
- Do not introduce a real LLM as the default path (FakeModel stays default; real channels are opt-in at runtime)
- Do not bypass the `read_file` sandbox (canonicalize + `starts_with(root)` + size/UTF-8 checks)
- Do not write session events outside `EventLog` or hand-roll `seq` allocation
- Do not log secrets (`DEEPSEEK_API_KEY`, tokens)
- Do not modify existing fields in `contracts/v1/plugin-host/` (protocol, lifecycle, tools, prompts) — additive changes require a contract version bump
- Do not let plugin tools shadow built-in tools (prefix is mandatory) or register plugin tools without going through `refresh_tools`
- Do not emit desktop-only events (`approval`, `question`, plugin events) on the native SSE stream
- Do not break `sessionId = agentId` on the desktop stream path
- Do not skip tenant filtering on session/event queries
- Do not remove `PATCH` from the CORS allow-methods list
- Do not commit `target/`, `.idea/` or generated artifacts

## Key Docs
- `README.md`, `README.en.md`
- `docs/0.1.0/`, `docs/0.2.0/`, `docs/0.2.1/`, `docs/0.2.2/`, `docs/0.2.3/`, `docs/0.3.0/` (spec / design / tasks / release notes)
- `contracts/README.md`
- `llms.txt`