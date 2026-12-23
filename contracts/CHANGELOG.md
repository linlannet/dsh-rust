# Changelog

契约版本与产品版本独立。破坏性变更必须新开大版本目录。

## [Unreleased]

### Changed

- 产品版本联动 0.2.3 → 0.3.0：`fixtures/http/desktop/001-config-effective/response.json` 的 `data.version` 同步为 `0.3.0`；契约版本仍为 `1.0.0`，schema/端点/字段无变更。

### Added

- 新增连接器账号契约：`v1/http/desktop/connector-diagnostic.schema.json`、`connector-account-status.schema.json`、`connector-assessment.schema.json` 与 `connector-account.response.schema.json`、`connector-accounts.response.schema.json`、`connector-assessments.response.schema.json`（状态枚举 `DISCONNECTED/AUTHORIZATION_REQUIRED/CONNECTED/EXPIRED/ERROR`，不含任何令牌字段）。
- 新增连接器端点：`GET /api/harness/connectors/assessments`、`GET /api/harness/connectors/accounts`、`GET /api/harness/connectors/accounts/{connectorId}`、`POST .../connect`、`GET .../oauth/callback`（免鉴权）、`POST .../disconnect`、`POST .../refresh`；`v1/openapi.yaml` 同步再生成。
- 新增 3 组 fixtures：评估目录（`http/desktop/017-connector-assessments`）、账号状态（`018-connector-accounts`）、发起连接（`019-connector-connect`）。
- 连接器从 `/api/harness` 降级面移出：命中显式路由，不再返回 `X-DSH-Degraded`。

- 新增 `v1/http/desktop/model-save.request.schema.json`、`model-active.request.schema.json`、`model-discover.request.schema.json`、`model-setting.response.schema.json`、`model-discovery.response.schema.json`：模型设置运行时写操作（保存/激活/删除/上游发现）。
- 新增 4 组 fixtures：模型保存（`http/desktop/013-model-save`）、激活（`014-model-active`）、上游发现（`015-model-discover`）、运行时可用模型（`016-runtime-models`）。

- 新增 `v1/http/desktop/api-key.schema.json`、`api-key.response.schema.json`、`api-keys.response.schema.json` 与 `v1/http/api-key-add.request.schema.json`、`api-key-remove.request.schema.json`：API Key 管理端点契约（仅脱敏视图）。
- 新增 `v1/http/audit-sessions.response.schema.json` 与 `v1/http/desktop/harness-plugin.response.schema.json`：审计分页与插件动作响应。
- 新增 6 组 fixtures：API Key 列表/新增/删除（`http/desktop/009-api-keys`、`010-api-key-add`、`011-api-key-remove`）、审计分页（`http/desktop/012-audit-sessions`）、插件热重载（`http/plugins/002-reload`）、插件事件（`persistence/003-plugin-events`）。
- 新增会话事件类型 `plugin_lifecycle`（`installed/activated/deactivated/reloaded/failed`）与 `plugin_tool_call`（`start/result`）；生命周期写入保留会话 `plugin-lifecycle`（不创建会话行），工具调用写入业务会话。新增 `v1/persistence/plugin-lifecycle.payload.schema.json`、`plugin-tool-call.payload.schema.json`；`validate.mjs` 支持 `meta.contracts.payloads` 按事件类型校验载荷。
- 桌面 SSE profile 新增 `plugin_tool_call`（`{pluginId,toolName,toolCallId,phase,success}`）；原生 `sse::encode` 跳过该事件，0.2.2 的 4 类 SSE 事件序列不变。
- 新增 `POST /api/harness/plugins/{pluginId}/reload`（单插件热重载）；插件宿主支持 `DSH_PLUGIN_HOST_INSTANCES` 实例池与 `DSH_PLUGIN_CONTAINER_MODE=none|process`。
- 插件安全：新增可选清单（`plugin.json`/`manifest.json`）与 `permissions` 声明；`DSH_PLUGIN_REQUIRE_SIGNATURE`/`DSH_PLUGIN_VERIFY_KEYS`/`DSH_PLUGIN_ENFORCE_PERMISSIONS` 控制验签与权限强制；签名算法 HMAC-SHA256（0.2.3 无新增依赖）。
- 新增 `GET /api/sessions/{session_id}/export?format=jsonl|text`（会话事件导出）与 `GET /api/audit/sessions`（只读分页审计），均受租户隔离约束。
- 迁移 `0003-event-tenant`：`session_event` 新增 `tenant` 列（默认 `default`），唯一约束改为 `(session_id, tenant, seq)`；`SessionRepository`/`EventLog` 新增租户参数，跨租户读取不可见。
- 新增 API Key 管理端点：`GET/POST/DELETE /api/harness/settings/api-keys`（需 `DSH_PLUGIN_ADMIN_TOKEN` 或回环）。响应仅返回 `{id,hint,tenant,source,createdAt}`，原始 key 不回显；`DSH_API_KEY`/`DSH_API_KEYS` 支持逗号分隔多值与 `key[:tenant]`，`DSH_API_KEYS_FILE` 为可选的受限持久化文件。
- 新增 `v1/http/desktop/question.schema.json`、`questions.response.schema.json`、`question-answer.request.schema.json`、`question-answer.response.schema.json`：人工提问列表项（`questionId/agentId?/questions[{id,question,header?,options?,multiSelect}]/createdAt?`）、回答请求与 `{submitted,error?}` 响应。
- 新增人工提问端点：`GET /api/harness/questions/runtime/pending`、`POST /api/harness/questions/runtime/{questionId}/answer`（桌面实际路径）、`POST /api/harness/questions/{questionId}/answer|skip`（设计文档路径）；`v1/openapi.yaml` 同步再生成。
- 新增 2 组 fixtures：待回答列表（`http/desktop/007-questions`）、提交回答（`http/desktop/008-question-answer`）。
- 新增内部事件 `RunEvent::QuestionAsked`：模型调用 `ask_user_question` 时 run 挂起；仅桌面 SSE profile 输出为 `question`，原生 `sse::encode` 跳过，线上事件序列不变。
- 新增 `v1/http/desktop/approval.schema.json`、`approvals.response.schema.json`、`policies.response.schema.json`：审批列表项（`approvalId/sessionId/toolName/displayCommand?/arguments?/createdAt?`）与策略信封。
- 新增 `v1/policy/tool-policy.schema.json`：工具策略（`rules[{tool,action,arguments?,reason?}]` + `default`），`tool` 支持 `*` 通配，规则首个匹配生效。
- 新增桌面审批端点：`GET /api/harness/approvals/runtime/pending`、`POST /api/harness/approvals/runtime/{approvalId}/resolve`（桌面实际路径）、`POST /api/harness/approvals/{id}/approve|reject`（设计文档路径）、`GET/PUT /api/harness/settings/policies`；`v1/openapi.yaml` 同步再生成。
- 新增 2 组 fixtures：待审批列表（`http/desktop/005-approvals`）、工具策略（`http/desktop/006-policies`）。
- 新增内部事件 `RunEvent::ApprovalRequired`：仅桌面 SSE profile 输出为 `approval`，原生 `sse::encode` 跳过，线上事件序列不变。
- 新增 `v1/common/error.schema.json#/$defs/errorCode`：登记稳定错误码集合（含 `storage_unavailable`、`stream_budget_exceeded`），只允许追加。
- 新增 `v1/http/plugin-status.response.schema.json`：`POST /api/harness/plugins/install` 与 `POST /api/harness/plugins/{pluginId}/deactivate` 的响应体（`pluginId`/`state`/`version`/`tools`）。
- 新增 `v1/http/plugins-list.response.schema.json`：`GET /api/harness/plugins` 响应体（`plugins` + `hostAvailable`）。
- `v1/plugin-host/lifecycle.schema.json` 增补 `$defs.initializeParams` 与 `$defs.initializeResult`，明确握手参数、协议版本与能力枚举；既有字段未改动。
- 路由表新增插件管理三端点（install / list / deactivate），`v1/openapi.yaml` 同步再生成。
- 新增 4 组 fixtures：插件握手（`plugin-host/002-handshake`）、PRE Hook 拒绝（`plugin-host/003-hook-deny`）、宿主崩溃（`plugin-host/004-host-crash`）、HTTP 安装（`http/plugins/001-install`）；工具调用成功复用既有 `plugin-host/001-tool-call`。
- 新增 `v1/http/session-events.request.schema.json` 与 `v1/http/session-events.response.schema.json`：`GET /api/sessions/{sessionId}/events` 的路径/查询参数与分页响应（`events` + `lastSeq`）。
- 新增 `v1/persistence/migrations/0001-baseline.sql`：随附于 `0001-baseline.md` 的 DDL 落地（`schema_migration`/`session`/`session_message`/`session_event`/`run`），幂等且只建表建索引。
- 路由表新增 `GET /api/sessions/{sessionId}/events`，`v1/openapi.yaml` 同步再生成。
- 新增 2 组 fixtures：回放分页（`http/session-events/001-replay-page`）、重启续跑（`persistence/002-restart-continuation`）。
- 新增 4 组运行时导出 fixtures：阻塞工具调用、流式文本、流式工具调用、取消。
- 新增 `tools/generate-openapi.mjs`，从路由表生成 `v1/openapi.yaml` 并支持 `--check`。
- 初始化 `v1` 骨架：common、http、sse、plugin-host、plugin-manifest、persistence、config、external。
- 初始化 `fixtures` 样例与 `tools` 校验脚本。

### Changed

- 模型设置写接口行为变更：`POST /api/harness/settings/models`、`POST /api/harness/settings/models/active`、`POST /api/harness/settings/models/discover`、`DELETE /api/harness/settings/models/{channelCode}` 由恒定 `A0400`（提示重启）改为真实执行并返回统一信封；`GET /api/harness/runtime/models` 仅返回启用且 `modelCode` 非空的渠道，且不含 `apiKeyRef`/`baseUrl`。

- `DSH_STORE` 改为从 `StorageRegistry` 选择后端（内置 `sqlite`/`memory`），未知值在配置阶段报错并列出可选名称；行为与 0.2.2 一致。

- **破坏性（rust 原生面）**：`GET /api/harness/plugins` 由 0.2.2 的 `{plugins, hostAvailable}` 对象改为桌面数组信封（`data: HarnessPlugin[]`），与桌面端 `listPlugins(): HarnessPlugin[]` 及 Java 侧一致；`plugins-list.response.schema.json` 保留为历史记录但不再被路由引用，`v1/openapi.yaml` 已切换到桌面 schema，相关集成测试同步更新。
- 新增桌面 schema：`session-summary`、`conversation-message`、`harness-plugin`、`workspace-entry`、`model-setting`、`agent-stream.request` 及对应响应封装；新增 `http/desktop/{001-config-effective,002-sessions,003-session-messages,004-plugins}` fixtures。
- 路由表新增桌面兼容端点：`/api/harness/console/sessions`、`.../{id}/messages`、`/api/agent/{agentId}/cancel`、`/api/agent/workspaces`（CRUD）、`/api/harness/settings/models`、`/api/harness/runtime/models`、`/api/harness/channels/presets`、审批/问题 pending 空态、插件 activate/enable/disable/uninstall/analyze-*。

### Compatibility

- 除 `GET /api/harness/plugins` 的收口变更外，其余为纯增量：既有请求/响应字段、SSE 事件名与终态语义均未变更；新增端点不替换任何现有端点。
- 原生 SSE 新增内部 `RunEvent::Started`，仅用于桌面 profile 的 `meta` 与 `agentId→runId` 登记；原生 `sse::encode` 跳过该事件，线上事件序列不变。
- 新增内部事件 `RunEvent::PluginToolCall`：原生 `sse::encode` 跳过，仅桌面 profile 输出为 `plugin_tool_call`；`plugin_lifecycle` 仅落事件日志，不进 SSE。
- 契约版本升为 `1.0.0`（2026-11-29 冻结）；字段与事件名在 1.x 内只增不改。

## [1.0.0] - 2026-11-29

### Added

- 冻结 `contracts/v1`：P1–P15 全部新增 schema 与 fixtures 通过 `validate.mjs`、`generate-openapi --check` 与 `contract_replay.rs`。
- 新增审计/导出/API Key/插件重载相关 schema 与 fixtures（见 Unreleased Added）。

### Changed

- `CONTRACT_VERSION`、`contracts/VERSION`、`fixtures/index.json` 与 OpenAPI `info.version` 统一升为 `1.0.0`；`/health`、`/api/harness/config/effective` 与 ready 行同步。
- 既有 `contracts/v1` schema/字段未修改，仅新增；原生 0.2.1/0.2.2 端点与 SSE 事件保持双轨。

## [1.0.0-draft.1] - 2026-11-27

### Added

- 首个草案版本。字段以 Java 基线录制结果为准，录制前不作为稳定承诺。
