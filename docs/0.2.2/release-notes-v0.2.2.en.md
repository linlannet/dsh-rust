# dsh-rust v0.2.2 Release Notes

> Released 2026-11-29 | Previous v0.2.1 | Contract version `1.0.0-draft.1`
>
> Theme: **everything is a plugin** — external plugin hosts connect over stdio JSON-RPC and can contribute tools, prompts and hook decisions.

## 1. Highlights

1. **Plugin host**: new `dsh-plugin-host` crate drives an external host process over newline-delimited JSON-RPC 2.0; protocol version `dsh-plugin-host/1`, handshake mismatch fails fast.
2. **Lifecycle**: `install → activate → deactivate`, idempotent on repeat; `failed` is recoverable only by reinstalling.
3. **Plugin tools**: registered into the same `ToolRegistry` as `plugin__{pluginId}__{toolName}`, callable by the ReAct loop; unregistered immediately on deactivate.
4. **Hooks**: `PRE_TOOL_USE` / `POST_TOOL_USE` may return `allow` / `block` / `deny`; `deny` short-circuits execution and the call is recorded as `conflict`. Hook timeouts and host failures fail open.
5. **Prompt injection**: hosts may push `prompts/register`; segments are ordered and joined into a system message for the model request, and are **not persisted** into the session.
6. **Self-healing**: after a host crash the supervisor restarts with 1s/2s/4s/8s/16s→30s backoff, giving up after 5 consecutive failures; `plugin.status` reconciles tools afterwards.

## 2. New capabilities

### 2.1 HTTP admin endpoints

| Method | Path | Description |
| --- | --- | --- |
| POST | `/api/harness/plugins/install` | Install and activate, returns plugin status |
| GET | `/api/harness/plugins` | List plugins plus `hostAvailable` |
| POST | `/api/harness/plugins/{pluginId}/deactivate` | Idempotent deactivate; unknown plugin → `404 not_found` |

```bash
# Install and activate (sourcePath must live under DSH_PLUGIN_ROOT)
curl -s -X POST http://127.0.0.1:8090/api/harness/plugins/install \
  -H 'content-type: application/json' \
  -H "x-plugin-admin-token: $DSH_PLUGIN_ADMIN_TOKEN" \
  -d '{"pluginId":"demo","pluginVersion":"1.0.0","runtimeType":"JAVA_NATIVE","sourcePath":"./plugins/demo.jar"}'

# Status
curl -s http://127.0.0.1:8090/api/harness/plugins

# Deactivate
curl -s -X POST http://127.0.0.1:8090/api/harness/plugins/demo/deactivate
```

### 2.2 Configuration

| Variable | Default | Description |
| --- | --- | --- |
| `DSH_PLUGIN_HOST_CMD` | empty (disabled) | Host executable; unset means no host is started |
| `DSH_PLUGIN_HOST_ARGS` | empty | Whitespace-separated args passed as an array, no shell |
| `DSH_PLUGIN_ROOT` | `./plugins` | Allow-listed root for install paths |
| `DSH_PLUGIN_TOOL_TIMEOUT_MS` | `30000` | Plugin tool timeout; returns `timeout`, no retry |
| `DSH_PLUGIN_HOST_START_TIMEOUT_MS` | `10000` | Handshake timeout |
| `DSH_PLUGIN_ADMIN_TOKEN` | empty | Admin token; without it only loopback is allowed |

### 2.3 Startup and shutdown

- Without `DSH_PLUGIN_HOST_CMD`: startup logs `plugin_host=disabled` and the admin endpoints return `unavailable` (`GET` list returns `200 + hostAvailable=false`).
- Host start failure: logged as `WARN`, the service still boots, plugin tool calls fail as `unavailable`.
- Shutdown order: stop supervisor → deactivate plugins → notify host → 5s grace → force kill.

## 3. Behavior changes and upgrade guide

- `Tool` gains a default `call_async` (returns `None`); existing synchronous tools are unchanged, asynchronous tools (plugins) override it and `dsh-case` awaits it directly.
- `ToolRegistry::register` now takes `&self` instead of `&mut self`; drop redundant `mut` in registration code.
- `AppState` gains `plugins` and `plugin_admin_token`; behavior without a plugin host matches 0.2.1.
- New workspace member `dsh-plugin-host` (depends only on `dsh-domain` and `dsh-types`); leaving the host command unset fully disables plugin support and is the rollback switch.
- Contract version unchanged (`1.0.0-draft.1`): no existing fields or SSE events changed; only plugin-related schemas and 4 fixture groups were added, and `openapi.yaml` was regenerated from the route table.

## 4. Known limitations

- Plugin events are logged only and never enter SSE (keeps the 0.2.2 SSE contract unchanged).
- The repository ships only `dsh-plugin-host-mock` for tests; production hosts are provided by the deployer.
- Admin endpoints have no `unauthorized` code in this release; auth failures reuse `invalid_request` (`401` deferred).
- Prompt segments are capped at 32 KiB each / 128 KiB total, truncated at character boundaries with a warning.
- Plugin tool names always use the `plugin__` prefix; collisions with built-in tools are skipped with a warning.
