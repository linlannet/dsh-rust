# dsh-rust v0.2.3 Release Notes (Draft)

> Status: **Draft** | P1–P8 complete, P9–P16 pending | Release date: TBD
>
> Previous version: v0.2.2 | Contract version: `1.0.0-draft.1` (frozen to `1.0.0` after P16)
>
> Theme: **Grow a desktop-compatible surface without breaking the native contract, and complete approvals and human-in-the-loop questions.**

## 1. Highlights

1. **Desktop compatibility layer**: `/api/harness/**` now uses a unified `{code,info,data}` envelope with A-coded errors, plus CORS, degraded markers and a desktop SSE profile. `dsh-desktop` can connect directly in External mode.
2. **Dual contracts side by side**: `POST /api/agent/stream` accepts both the desktop body (`message`) and the native body (`content`), routed to the desktop profile or the 0.2.2 native event sequence respectively. Native contracts do not regress.
3. **Sidecar hosting contract**: CLI flags, a single-line ready message on stdout, graceful SIGTERM shutdown and exit-code conventions, suitable for Tauri Managed mode.
4. **Approval and policy matrix**: `ToolPolicy` supports wildcards and argument conditions. When `approve` matches, the run suspends until the desktop approves or rejects it; timeouts follow the configured action.
5. **Human-in-the-loop questions**: the model calls `ask_user_question`; the run suspends for an answer. Answer or skip both return as tool results so reasoning continues; timeouts skip automatically.

## 2. New Capabilities

### 2.1 Desktop Compatibility Surface

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/harness/config/effective` | Version, contract version and capability set for desktop health checks |
| GET | `/api/harness/console/sessions` | Session summaries (`limit/offset`) |
| GET | `/api/harness/console/sessions/{id}/messages` | Projected conversation messages |
| POST | `/api/agent/stream` | Desktop body routed to the desktop SSE profile |
| POST | `/api/agent/{agentId}/cancel` | Cancel a run by `agentId` |
| GET | `/api/harness/plugins` | Plugin list in desktop array shape |
| POST | `/api/harness/plugins/{id}/activate|deactivate` | Plugin lifecycle mapping |
| GET/POST | `/api/agent/workspaces**` | Workspace CRUD within the whitelist |
| GET | `/api/harness/settings/models**` | Read-only model settings |

Unmatched `/api/harness/*` requests return an empty payload with `X-DSH-Degraded: 1`; with `DSH_COMPAT_STRICT=1` they return 404 instead.

### 2.2 Approvals and Policies

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/harness/approvals/runtime/pending` | Pending approvals |
| POST | `/api/harness/approvals/runtime/{id}/resolve` | Desktop path; `verdict=ALLOW_ONCE｜ALLOW_SESSION｜DENY｜CANCEL` |
| POST | `/api/harness/approvals/{id}/approve|reject` | Design path; `approve` may carry modified arguments |
| GET/PUT | `/api/harness/settings/policies` | Read or replace the in-memory policy |

- Decision chain: PRE Hook short-circuit → policy → tool execution → POST Hook.
- With no policy configured, `default=allow` and behavior matches 0.2.2.
- Approval timeout defaults to `deny` and is configurable; pending approvals are rejected on shutdown.

### 2.3 Human-in-the-loop Questions

| Method | Path | Description |
| --- | --- | --- |
| GET | `/api/harness/questions/runtime/pending` | Pending questions |
| POST | `/api/harness/questions/runtime/{id}/answer` | Desktop path; submit `answers` |
| POST | `/api/harness/questions/{id}/answer|skip` | Design paths |

- Triggered by the built-in `ask_user_question` tool; the run suspends and emits `QuestionAsked`.
- The desktop SSE profile adds a `question` event; native `sse::encode` skips it.
- Answer and skip are successful tool results and the run continues; timeouts act as skip, cancellation ends the run.

### 2.4 Sidecar Hosting

- `--version` / `--help` / `--bind` / `--api-key` / `--data-dir`; unknown flags produce a Chinese error and `exit 2`.
- After binding, a single-line JSON ready message is written to stdout; logs go to stderr.
- Graceful SIGTERM shutdown; configuration/bind errors exit 1, normal shutdown exits 0.
- Unix `sidecar-smoke`: spawn → ready → `/health` → SIGTERM → exit 0.

### 2.5 New Configuration

| Variable | Default | Description |
| --- | --- | --- |
| `DSH_API_KEY` | empty (no auth) | Compatibility-surface key; accepts `X-API-Key` and `Authorization: Bearer` |
| `DSH_CORS_ORIGINS` | Tauri/localhost list | Allowed origins |
| `DSH_COMPAT_STRICT` | `0` | Disable the `/api/harness` fallback |
| `DSH_TOOL_POLICY` | empty | Path to the tool policy JSON file |
| `DSH_APPROVAL_TIMEOUT_S` | `300` | Approval/question wait timeout; `0` is invalid |
| `DSH_APPROVAL_ON_TIMEOUT` | `deny` | Approval timeout action: `allow｜deny` |

## 3. Behavior Changes and Upgrade Guide

- **Breaking change**: `GET /api/harness/plugins` changed from the 0.2.2 `{plugins,hostAvailable}` object to the desktop array envelope `data: HarnessPlugin[]`.
- Native plugin management endpoints (`/api/harness/plugins/install`, etc.) keep the 0.2.2 contract and are not enveloped.
- The native SSE event sequence is unchanged; `approval`/`question` appear only in the desktop profile.
- With no `DSH_TOOL_POLICY`, approvals are disabled and existing tool calls behave as before.
- With no `DSH_API_KEY`, authentication is not enforced, so External mode works out of the box.

## 4. Contracts and Compatibility

- Added desktop envelope/DTO, approval, policy and question schemas; `v1/openapi.yaml` regenerated.
- Current contract stats: **56 schemas / 115 refs / 22 fixtures / 0 warnings**.
- Native 0.2.1/0.2.2 contract cases remain green.
- `contractVersion` stays `1.0.0-draft.1` and will be frozen to `1.0.0` after P16.

## 5. Verification

| Gate | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | Pass |
| `cargo test --workspace` | **214 passed / 0 failed** |
| `node contracts/tools/validate.mjs` | 56 schemas / 115 refs / 22 fixtures / 0 warnings |
| `node contracts/tools/generate-openapi.mjs --check` | No diff |
| `sidecar-smoke` (Unix) | Pass |

## 6. Known Limitations and Pending Work

This draft covers P1–P8 only. The following remain:

- P9: Multi-key auth, API key management endpoints, complete Bearer allowlist.
- P10: Row-level multi-tenant isolation and cross-tenant invisibility tests (only tenant context and base fields are done).
- P11: Event archiving/cleanup, session export and audit.
- P12: Pluggable storage backends.
- P13: Plugin signing, sandboxing and permission declarations.
- P14: Multi-instance/container isolation and fine-grained hot reload.
- P15: Plugin event stream extension (`session_event` + SSE).
- P16: Contract freeze `1.0.0` and full fixture replay.
- P17: README/AGENTS updates, version bump `0.2.2 → 0.2.3`, English notes and `dsh-desktop` coordinated release confirmation.
- Real DeepSeek integration has not been exercised; the desktop approval/question UI must be merged in the `dsh-desktop` repository.
