# dsh-rust v0.2.3 Release Notes (P17 Closure)

> Status: **P1–P19 complete (desktop Managed launch coordinated, GUI smoke passed; P19 adds connector accounts); tagging/publishing pending** | Release date: to be coordinated with `dsh-desktop` | Previous version: v0.2.2
>
> Contract version: `1.0.0` (frozen in P16) | Product version: `0.2.3`
>
> Theme: **Desktop access + capability completion** — grow a desktop-compatible surface without breaking the native contract, complete approvals and human-in-the-loop questions, authentication, multi-tenancy, event governance, pluggable storage and plugin security, and freeze the contract at `1.0.0`.

## 1. Highlights

1. **Desktop compatibility layer**: `/api/harness/**` now uses a unified `{code,info,data}` envelope with `A0xxx` error codes, plus CORS, an `X-DSH-Degraded` surface and a desktop SSE profile. `dsh-desktop` can connect in either External mode or via a Managed sidecar.
2. **Dual contracts side by side**: the same `POST /api/agent/stream` accepts both the desktop body (`message`) and the native body (`content`), routed to the desktop event whitelist or the 0.2.2 native event sequence. Native contracts do not regress.
3. **Sidecar hosting contract**: `--version/--help/--bind/--api-key/--data-dir`, a single-line ready message on stdout, graceful SIGTERM shutdown and exit-code conventions for Tauri Managed mode.
4. **Approval and policy matrix**: `ToolPolicy` supports `*` wildcards and argument conditions. When `approve` matches, the run suspends until approved or rejected; timeouts follow the configured action.
5. **Human-in-the-loop questions**: the model calls `ask_user_question`; the run suspends for an answer. Answer or skip both return as tool results so reasoning continues; timeouts skip automatically.
6. **Authentication and multi-tenancy**: multiple API keys, `X-API-Key`/`Bearer` support, management endpoints and an unauthenticated allowlist; row-level `tenant_id` isolation for sessions, events and plugin configuration.
7. **Long-running operation**: time-based event archiving/cleanup, JSONL session export and a read-only audit view; `sqlite`/`memory` storage backends are switchable.
8. **Plugin governance**: manifest signature verification, permission and path checks, a host instance pool, per-plugin hot reload, and plugin lifecycle/tool-call events in the session event stream and desktop SSE.
9. **Runtime model settings**: channels are generalized to any OpenAI-compatible service. The desktop "Settings → Models" page can add/edit/enable/delete channels and sync upstream model lists; config is atomically persisted to `models.json` (Unix 0600) and survives restarts, and activation takes effect on the next step without changing startup env or restarting the service.
10. **Connector accounts**: mirrors dsh-java 0.2.3 `dsh-connector-providers` with `/api/harness/connectors/**` and five providers (Feishu/WeCom/DingTalk acquire tokens server-side, Notion/Linear use OAuth2), with AES-256-GCM token caching. The desktop "Extensions → Connectors" page is no longer empty under `DSH_AGENT_RUNTIME=rust`.

## 2. New Capabilities

### 2.1 Desktop Compatibility Surface

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/harness/config/effective` | Version, contract version and capability set for desktop health checks |
| GET | `/api/harness/console/sessions` | Session summaries (`limit/offset`) |
| GET | `/api/harness/console/sessions/{id}/messages` | Projected conversation messages |
| POST | `/api/agent/stream` | Requests containing `message` use the desktop SSE profile |
| POST | `/api/agent/{agentId}/cancel` | Cancel a run by `agentId` |
| GET | `/api/harness/plugins` | Plugin list in desktop array shape |
| POST | `/api/harness/plugins/activate` | Activate a plugin |
| POST | `/api/harness/plugins/{id}/enable｜disable｜reload｜deactivate｜uninstall` | Plugin lifecycle actions |
| POST | `/api/harness/plugins/analyze-jar｜analyze-maven` | Plugin analysis (readable notice in this version) |
| GET/POST | `/api/agent/workspaces` | List/create workspaces within the sandbox-root whitelist |
| PATCH/DELETE | `/api/agent/workspaces/{name}` | Rename/delete a workspace |
| GET/POST | `/api/harness/settings/models` | List/add-or-update model channels (effective at runtime, persisted to `DSH_MODELS_FILE`) |
| POST | `/api/harness/settings/models/active` | Switch the active channel |
| POST | `/api/harness/settings/models/discover` | Proxy the upstream model list (openai/anthropic/ollama) |
| DELETE | `/api/harness/settings/models/{channelCode}` | Delete a channel; deleting the active one promotes the first enabled channel |
| GET | `/api/harness/runtime/models` | Runtime available models (enabled with a model code; no key/baseUrl) |
| GET | `/api/harness/channels/presets` | Channel presets (empty in this version) |

Unmatched `/api/harness/*` requests return an empty payload with `X-DSH-Degraded: 1`; with `DSH_COMPAT_STRICT=1` they return 404. CORS allows `GET/POST/PUT/PATCH/DELETE/OPTIONS`, so desktop workspace rename works.

### 2.2 Approvals and Policies

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/harness/approvals/runtime/pending` | Pending approvals (tenant-filtered) |
| POST | `/api/harness/approvals/runtime/{id}/resolve` | Desktop path; `verdict=ALLOW_ONCE｜ALLOW_SESSION｜DENY｜CANCEL` |
| POST | `/api/harness/approvals/{id}/approve｜reject` | Design path; `approve` may carry modified arguments |
| GET/PUT | `/api/harness/settings/policies` | Read/replace tool policy (admin token or loopback) |

- Decision chain: PRE Hook short-circuit → policy (`allow`/`deny`/`approve`) → tool execution → POST Hook.
- With no policy configured, `default=allow`, matching 0.2.2 behavior.
- Approval timeout defaults to `deny`; on shutdown all in-flight approvals are denied so runs cannot hang.

### 2.3 Human-in-the-loop Questions

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/harness/questions/runtime/pending` | Pending questions |
| POST | `/api/harness/questions/runtime/{id}/answer` | Desktop path; submit answers |
| POST | `/api/harness/questions/{id}/answer｜skip` | Design path |

- Triggered by the built-in `ask_user_question` tool; the run suspends and emits `QuestionAsked`.
- The desktop SSE profile adds a `question` event; native `sse::encode` skips it.
- Answer/skip both return as successful tool results so the run continues; timeout skips, cancellation terminates.

### 2.4 Sidecar Hosting

- `--version` / `--help` / `--bind` / `--api-key` / `--data-dir`; unknown flags print a Chinese error and `exit 2`.
- After binding, stdout prints a single-line JSON ready message; logs go to stderr.
- Graceful SIGTERM shutdown; configuration/bind errors `exit 1`, normal shutdown `exit 0`.
- Unix `sidecar-smoke`: spawn → ready → auth 401/200 → SIGTERM → exit 0 with no orphan processes.
- Desktop 0.2.3 coordination: Managed mode still launches the Java JAR by default (EMIS / bots / digital humans come from dsh-java; connectors exist on both runtimes, see §2.11); set `DSH_AGENT_RUNTIME=rust` / `DSH_RUST_BIN` to opt into this sidecar, and the desktop falls back to Rust when Java is unavailable. Releases bundle `resources/agent/dsh-runtime`.

### 2.5 Authentication and Multi-tenancy

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/harness/settings/api-keys` | List key metadata (masked hints and fingerprints only) |
| POST | `/api/harness/settings/api-keys` | Add a key |
| DELETE | `/api/harness/settings/api-keys` | Delete a key by fingerprint |

- `DSH_API_KEY` / `DSH_API_KEYS` / `DSH_API_KEYS_FILE` support multiple keys and `key[:tenant]` mapping; both `X-API-Key` and `Authorization: Bearer` work.
- Unauthenticated allowlist: `GET /health`, `GET /api/harness/config/effective` and the connector OAuth callback (`GET /api/harness/connectors/accounts/{id}/oauth/callback`); when no key is configured, behavior matches 0.2.2.
- `X-Tenant-Id` selects the tenant (default `default`); sessions, events and plugin configuration are isolated by `tenant_id`; cross-tenant access is treated as not found.

### 2.6 Event Governance, Export and Audit

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/sessions/{sessionId}/events` | Replay by `seq` with pagination |
| GET | `/api/sessions/{sessionId}/export` | Export as JSONL |
| GET | `/api/audit/sessions` | Read-only audit view (paginated) |

- `DSH_EVENT_RETENTION_DAYS` archives expired events to `<tenant>/<YYYY-MM-DD>.jsonl` before cleanup; in-flight runs are re-checked before deletion.
- `DSH_EVENT_ARCHIVE_BEFORE_CLEAN` controls whether archiving happens before cleanup.

### 2.7 Pluggable Storage

- `DSH_STORE=sqlite｜memory`; `DSH_DB_PATH` sets the SQLite file, `memory` is the rollback path.
- `SessionRepository` / `EventLog` enforce tenant and archive logic behind backend traits; adding a backend only requires implementing the ports.

### 2.8 Plugin Security, Host Pool and Hot Reload

- Manifest HMAC-SHA256 verification (`DSH_PLUGIN_REQUIRE_SIGNATURE` + `DSH_PLUGIN_VERIFY_KEYS`), permission declarations and a `sourcePath` allowlist.
- `DSH_PLUGIN_HOST_INSTANCES` enables a host instance pool routing by plugin hash; `DSH_PLUGIN_CONTAINER_MODE=process` runs one child process per instance (`docker` is reserved but not implemented).
- `POST /api/harness/plugins/{id}/reload` reloads a single plugin without disturbing other in-flight calls.
- Plugin lifecycle and tool calls are written to the session event stream (`plugin_lifecycle` / `plugin_tool_call`) and emitted on desktop SSE.

### 2.9 Contract Freeze

- `CONTRACT_VERSION`, `contracts/VERSION`, `fixtures/index.json` and OpenAPI `info.version` are all `1.0.0`.
- Existing `contracts/v1` schemas/fields are unchanged; new capabilities are additive; native endpoints remain on the original track.
- Contract stats: **76 schemas / 180 refs / 35 fixtures / 0 warnings**.

### 2.10 New Configuration

| Variable | Default | Description |
| --- | --- | --- |
| `DSH_API_KEY` | empty | Single access key; enables authentication when set |
| `DSH_API_KEYS` | empty | Comma-separated keys, `key[:tenant]` supported |
| `DSH_API_KEYS_FILE` | empty | Key file (one `key[:tenant]` per line, comments allowed) |
| `DSH_DEFAULT_TENANT` | `default` | Tenant used when none is reported |
| `DSH_CORS_ORIGINS` | empty (echo) | Allowed origins |
| `DSH_COMPAT_STRICT` | `0` | Disable `/api/harness` fallback and return 404 |
| `DSH_TOOL_POLICY` | empty | Tool policy JSON file path |
| `DSH_APPROVAL_TIMEOUT_S` | `300` | Approval/question wait timeout; must be greater than 0 |
| `DSH_APPROVAL_ON_TIMEOUT` | `deny` | Timeout action: `allow｜deny` |
| `DSH_EVENT_RETENTION_DAYS` | `0` | Event retention in days; 0 disables cleanup |
| `DSH_EVENT_ARCHIVE_BEFORE_CLEAN` | `1` | Archive before cleanup |
| `DSH_EVENT_ARCHIVE_DIR` | `./data/archive` | Archive directory |
| `DSH_PLUGIN_REQUIRE_SIGNATURE` | `0` | Require manifest signature verification |
| `DSH_PLUGIN_VERIFY_KEYS` | empty | Verification keys (comma-separated) |
| `DSH_PLUGIN_ENFORCE_PERMISSIONS` | `0` | Enforce plugin permission declarations |
| `DSH_PLUGIN_HOST_INSTANCES` | `1` | Number of host instances (at least 1) |
| `DSH_PLUGIN_CONTAINER_MODE` | `process` | `none｜process` (`docker` not implemented) |
| `DSH_CONNECTOR_TOKEN_KEY` | empty (random) | Connector token cache key (Base64 32 bytes); a random session key is generated when unset |
| `DSH_FEISHU_APP_ID` / `DSH_FEISHU_APP_SECRET` | empty | Feishu connector credentials |
| `DSH_WECOM_CORP_ID` / `DSH_WECOM_CORP_SECRET` | empty | WeCom connector credentials |
| `DSH_DINGTALK_APP_KEY` / `DSH_DINGTALK_APP_SECRET` | empty | DingTalk connector credentials |
| `DSH_NOTION_CLIENT_ID` / `DSH_NOTION_CLIENT_SECRET` | empty | Notion OAuth2; the connector is not registered when unset |
| `DSH_LINEAR_CLIENT_ID` / `DSH_LINEAR_CLIENT_SECRET` | empty | Linear OAuth2; the connector is not registered when unset |
| `DSH_NOTION_REDIRECT_URI` / `DSH_LINEAR_REDIRECT_URI` | `http://localhost:8090/api/harness/connectors/accounts/{id}/oauth/callback` | OAuth callback URL (Rust defaults to 8090, Java to 8080) |

### 2.11 Connector Accounts (dsh-java 0.2.3 sync)

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/harness/connectors/assessments` | Assessment catalog (7 entries: feishu/wecom/dingtalk/notion/linear/tencent-docs/tencent-meeting (same order as Java)) |
| GET | `/api/harness/connectors/accounts` | Account statuses (sorted by `connectorId`, passively refreshed on read) |
| GET | `/api/harness/connectors/accounts/{connectorId}` | Single account status; unregistered → `A0400` |
| POST | `/api/harness/connectors/accounts/{connectorId}/connect` | Start or restart authorization |
| GET | `/api/harness/connectors/accounts/{connectorId}/oauth/callback` | OAuth callback (unauthenticated) |
| POST | `/api/harness/connectors/accounts/{connectorId}/disconnect` | Disconnect and clear the encrypted cache |
| POST | `/api/harness/connectors/accounts/{connectorId}/refresh` | Explicit refresh |

- State machine: one-time `state` (600s TTL, constant-time compare), passive refresh of expired grants, local-first logout; failures collapse into `{code,message,retryable}` diagnostics without leaking vendor payloads.
- Tokens: AES-256-GCM, ciphertext `Base64URL(nonce||ciphertext)` in a process-local map, AAD-bound to `connectorId`; tokens never appear in responses or logs.
- Registration: Feishu/WeCom/DingTalk are always registered (missing credentials yield `*_CREDENTIALS_REQUIRED`); Notion/Linear register only when client credentials exist.
- **Callback port differs from dsh-java**: the Java runtime defaults to `http://localhost:8080/api/harness/connectors/accounts/{id}/oauth/callback` (its service port), while the Rust sidecar binds 8090 and defaults to `http://localhost:8090/...`. Set `DSH_NOTION_REDIRECT_URI` / `DSH_LINEAR_REDIRECT_URI` to the actually bound port when registering the callback in the Notion / Linear console, switching runtimes, or changing `--bind`; otherwise the browser hits an unbound port and the authorization code is never exchanged.
- The surface is no longer part of the T2 degraded set; `A0503` is returned when connectors are not assembled.

## 3. P17 Closure Work

### 3.1 Documentation and Release Surface

- Refreshed `README.md` / `README.en.md`, `AGENTS.md` and `llms.txt` for the 0.2.3 capability surface and configuration.
- Completed the `docs/0.2.3/` release notes (Chinese and English) and development notes; this document records the P17 closure conclusion.

### 3.2 Joint Endpoint Debugging with dsh-java

An OpenAI-compatible mock model (`127.0.0.1:28080`) was used while running dsh-rust (`8091`, FakeModel + memory) and dsh-java (`8092`, standalone + H2) side by side. Health, config, sessions, messages, SSE, cancellation, plugins, approvals, workspaces and authentication surfaces were compared endpoint by endpoint.

**Two defects found and fixed:**

1. **Desktop conversations did not reuse sessions by `agentId`**: the desktop stream path passed an empty `session_id`, so every turn with the same `agentId` created a new session and history could not continue, violating spec A5. It now uses `sessionId = agentId`, with an integration test asserting one session across two turns.
2. **CORS preflight lacked `PATCH`**: desktop workspace rename calls `PATCH /api/agent/workspaces/{name}`, but `Access-Control-Allow-Methods` did not include `PATCH`, so WebView preflight would be blocked. `PATCH` is now allowed.

**Implementation-specific differences (intentional, non-blocking for the desktop):**

| Item | dsh-rust | dsh-java |
| --- | --- | --- |
| `GET /health` | 200 with product and contract versions | Path not provided |
| Native `POST /api/agent/message` | Native `content[]`, no envelope | `message` string with envelope |
| Plugin page | Degrades to `A0503` without a host | Java-native plugins manageable |
| Workspaces | Directories under the sandbox root | Dedicated `./workspaces` |
| Cancel unknown agent | `A0404/404` | `00000` idempotent |

The desktop only relies on streaming with the `message` body and the `/api/harness/**` envelope, so these differences do not block External or Managed access.

### 3.3 Verification Results

| Gate | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | Pass |
| `cargo test --workspace --all-features` | **326 passed / 0 failed** |
| `node contracts/tools/validate.mjs` | **76 schemas / 180 refs / 35 fixtures / 0 warnings** |
| `node contracts/tools/generate-openapi.mjs --check` | No diff |
| `sidecar-smoke` (Unix) | spawn → ready → auth 401/200 → SIGTERM → exit 0; with MockHost enabled the host child is reaped too |
| Desktop GUI smoke (ManagedRust) | dev build launch → chat → approval suspend/resume → `done` → graceful exit, no orphan process |
| Layering check | `dsh-domain` has no tokio/axum/rusqlite |
| Endpoint debugging | Health, sessions, SSE, tools, approvals and auth behave as expected |

## 4. Behavior Changes and Upgrade Guide

- **Breaking change**: `GET /api/harness/plugins` changed from the 0.2.2 `{plugins,hostAvailable}` object to the desktop array envelope `data: HarnessPlugin[]`.
- Desktop stream `sessionId` now equals `agentId`; multiple turns with the same `agentId` reuse one session so history continues.
- Native plugin management endpoints (`/api/harness/plugins/install`, etc.) keep the 0.2.2 contract without envelopes.
- Native SSE event sequences are unchanged; `approval`/`question`/`plugin_tool_call` only appear in the desktop profile.
- Without `DSH_TOOL_POLICY` no approvals are produced; without `DSH_API_KEY` no authentication is required, so External mode works out of the box.
- Upgrade: replace the binary → keep `DSH_DB_PATH` (default `./data/dsh-rust.db`) → verify `/health.contractVersion = 1.0.0` → confirm session history and workspaces in the desktop client.
- Release action: bump the product version `0.2.2 → 0.2.3`, sync `/health`, `config/effective` and README, and record all changes in `CHANGELOG.md`.

## 5. Contracts and Compatibility

- Added desktop envelope/DTO, approval, policy, question, API key, plugin reload, audit/export and plugin event schemas; regenerated `v1/openapi.yaml`.
- 0.2.1/0.2.2 native contract suites remain green; existing fields are unchanged and only additive changes were made.
- `contractVersion` is frozen at `1.0.0`; `/health` and `config/effective` report it.

## 6. Known Limitations

- A single DeepSeek channel has passed real end-to-end verification (model discovery, desktop-contract streaming chat, and configuration persistence across restarts); other real upstream providers have not been individually verified. FakeModel remains the default. The startup environment only selects the seed channel, which can be switched at runtime from the model page.
- Desktop approval/question UI and Managed (Java/Rust) launch ship with `dsh-desktop` 0.2.3 and passed GUI smoke testing; the multi-tenant UI remains a later version.
- Plugin signing uses a shared-key HMAC-SHA256 (no new dependency in this version), not a public-key trust chain; a distribution trust system would require replacement.
- Container isolation ships `process` only; `docker` and other runtimes are reserved interfaces.
- T2 advanced domains (digital humans, devices, A2A, collaboration, channels, bots, etc.) are degraded empty states, not real implementations.
- Connector OAuth callbacks default to a different port than dsh-java: 8090 for the Rust sidecar vs 8080 for Java; override `DSH_{NOTION,LINEAR}_REDIRECT_URI` when switching runtimes or changing `--bind`.
- Multi-tenancy is row-level isolation in one database; SQLite remains single-process, single-file, without cross-host shared storage.

## 7. Upstream alpha.4 sync (2026-12-11)

- Tool descriptors now accept an optional `environmentMode` (`bound`/`explicit`/`independent`, defaulting to independent); `read_file` is bound and the other built-ins are independent. This is metadata only and does not change tool execution or approval.
- Contract version stays at 1.0.0 with backward-compatible payloads. Fork inclusive-seq, compaction handoff, and session-store prototype-name guards were assessed as not applicable to this sidecar and were not ported.
- Verification commands and results are recorded in `release-v0.2.3-development-notes.md` section 5.

## 8. Implementation closeout (2026-12-12)

- Aligned with the dsh-java 0.2.3 closeout: the sole adopted alpha.4 item (`environmentMode` metadata) was reviewed and kept behavior-neutral; the three not-applicable assessments remain. P19 connector accounts (7 endpoints / 5 providers / AES-256-GCM token cache) were added the same day, moving connectors out of the T2 degraded surface.
- Full gate re-run passed: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `cargo test --workspace --all-features` (326 passed / 0 failed), contract validation (76 schemas / 180 refs / 35 fixtures / 0 warnings), and `generate-openapi.mjs --check` with no diff.
- Product version `0.2.3` and contract version `1.0.0` are unchanged; stale wording in `llms.txt` and `CHANGELOG.md` was corrected.
