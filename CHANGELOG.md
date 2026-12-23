# 版本

> 各版本详情见 `docs/<version>/release-v<version>-development-notes.md`；以下按 crate 与工程项记录变更。

## 版本号：0.3.0
- 更新日期：2026-12-23
- 状态：参考源 0.3.0-rc.4 内核对齐（2 项）+ 跨仓协同对账 + 六仓版本联动已完成
- 详情：docs/0.3.0/spec.md、docs/0.3.0/design.md、docs/0.3.0/tasks.md、docs/0.3.0/collaboration.md
- 参考源：`dsh-v0.2.3-alpha.4`（da0d984253）→ `dsh-v0.3.0-rc.4`（9e7a095561），1193 提交 / 899 非合并提交 / 8676 文件
- 契约版本：1.0.0（独立于产品版本，保持冻结）

- **版本联动（六仓统一 0.2.3 → 0.3.0）**：
  - workspace `Cargo.toml` / `Cargo.lock` 升至 0.3.0；`/health`、sidecar `ready` 行与 `config/effective` 运行版本随 `CARGO_PKG_VERSION` 变为 `0.3.0`；`contracts/fixtures/http/desktop/001-config-effective/response.json` 同步 `"version": "0.3.0"`（契约版本仍为 1.0.0）
  - `AGENTS.md`、`llms.txt`、`README.md` / `README.en.md` badge 与当前版本说明、`docs/0.3.0/` 同步；同批联动 dsh-java / dsh-desktop / dsh-mobile（0.2.2 → 0.3.0）/ dsh-java-plugins / dsh-java-release
- **阻塞式提问超时**：`dsh-types` 新增 `QuestionTimeoutView`；`dsh-case::run_registry` 新增 `MAX_QUESTION_TIMEOUT_MS`、`validate_question_timeout`（0 或超 2147483647ms → `BAD_TIMEOUT` / `invalid_request`）、`suspend_question_with_timeout`、`question_timeout`、`question_timeout_ms`、`question_timeout_held`、`hold_question_timeout`，并在 resolve / skip_all / drop 时清理超时状态；`runner::ask_user_question` 入口校验时长，等待循环支持 hold，到期以 `ErrorCode::Timeout` + 消息前缀 `ASK_TIMED_OUT:` 失败并终止问题单（迟到回答 `conflict`），取消/跳过/回答/通道关闭语义不变；模型面 Schema 不变
- **进度更新提示段**：`dsh-plugin-host::prompts` 新增 `PROGRESS_UPDATES_SECTION`（`behavior:progress-updates`，order 1，位于人设之后）、`PROGRESS_UPDATES_TEXT`、`PromptSet::with_builtin_defaults()` 与 `remove_section(name)`；`dsh-runtime` 始终把同一 `PromptSet` 注入 `AgentService`（无插件宿主时也生效），启用插件宿主时同时交给 `PluginHostService`
- 不适用/已满足项（fork、PTC、workflow/Ralph、chat preset、bash、fs_search、MCP、latest-reminder、pi-ai 等 13 项）与排除口径记录于 `docs/0.3.0/spec.md` §3/§4
- **跨仓协同对账（dsh-java × dsh-rust）**：新增 `docs/0.3.0/collaboration.md`（4+2 采纳项对照、行为一致性核对、差异登记、桌面策略与后续待办）；以 0.3.0 产物完成双运行时冒烟（18091/18092），`/health` 返回 `version=0.3.0`、`questions/approvals runtime pending` 信封均为 `code=00000`、`data=[]`；既有差异（Rust 独有 `/health`、`info` ok/success、`config/effective` 体结构）未变
- **质量**：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-features`（332 passed / 0 failed；首轮遇 `model::store` 临时目录并行碰撞的既有偶发失败，隔离通过且复跑全量通过）通过；未新增依赖、未改契约 schema/字段

## 版本号：0.2.3
- 更新日期：2026-11-29，2026-12-02，2026-12-12
- 状态：P1–P19 已完成（0.2.3 收口）
- 详情：docs/0.2.3/spec.md、docs/0.2.3/design.md、docs/0.2.3/tasks.md、docs/0.2.3/release-notes-v0.2.3.md
- 契约版本：1.0.0（独立于产品版本）

- **新增**：
  - **连接器账号（同步 dsh-java 0.2.3 `dsh-connector-providers`）**：新增 `/api/harness/connectors/**` 七个端点（评估目录、账号列表、单账号、连接、OAuth 回调、断开、刷新）；`dsh-domain::connector` 提供 `ConnectorAccountPort`/`ConnectorTokenCache` 端口与统一状态机（一次性 state TTL 600s、恒定时间比较、读取时被动刷新、本地优先登出）；`dsh-infra::connector` 提供 AES-256-GCM 密文令牌缓存（AAD 绑定 connectorId）与 5 个渠道 Provider（飞书/企业微信/钉钉服务端取号，Notion/Linear OAuth2）；连接器移出 T2 降级面，未装配时返回 `A0503`；评估目录顺序、厂商错误归类（响应不可解析=可重试取号失败、厂商拒绝=不可重试）、缓存写失败折叠为 `CONNECT_FAILED/AUTHORIZATION_FAILED/REFRESH_FAILED` 状态、`TOKEN_CACHE_UNAVAILABLE` 可重试，均与 dsh-java 逐条对齐
  - **运行时模型设置**：新增 `ModelRuntime`（实现 `ModelPort` 热切换）、`ModelFactory`/`ModelDiscovery`/`ModelStore` 端口、`RuntimeModelFactory`、`HttpModelDiscovery` 与 `JsonModelStore`；`POST/DELETE /api/harness/settings/models*` 由恒定 `A0400` 改为真实保存/启用/删除，`POST .../discover` 代理 openai/anthropic/ollama 上游模型列表；渠道泛化为任意 OpenAI 兼容服务，配置原子落盘 `DSH_MODELS_FILE`（默认 `./data/models.json`，Unix 0600）重启保留，激活后下一步生效；`GET /api/harness/runtime/models` 仅返回启用且已选模型的渠道（不含 key/baseUrl）
  - **桌面兼容层**：`/api/harness/**` 统一 `{code,info,data}` 信封与 A 编码错误、CORS、`X-DSH-Degraded` 降级；`config/effective`、会话列表/历史消息、桌面 SSE profile（`meta/chunk/step_break/tool_result/approval/question/done/error`）、按 `agentId` 取消、插件页、工作区与模型设置运行时面
  - **Sidecar 托管契约**：CLI `--version/--help/--bind/--api-key/--data-dir`、stdout 单行 ready、SIGTERM 优雅关闭、退出码约定与 `sidecar-smoke`
  - **审批与权限矩阵**：`ToolPolicy`（`*` 通配、参数条件、默认 `allow`）、`ApprovalTicket` 挂起/恢复、`ApprovalRequired` 事件；`GET /api/harness/approvals/runtime/pending`、`POST .../runtime/{id}/resolve`（桌面路径）与 `.../{id}/approve|reject`（设计路径）、`GET/PUT /api/harness/settings/policies`
  - **人工介入**：模型调用 `ask_user_question` 触发 `QuestionAsked`；`GET /api/harness/questions/runtime/pending`、`POST .../runtime/{id}/answer`（桌面路径）与 `.../{id}/answer|skip`（设计路径）；回答/跳过作为工具结果让 run 继续，超时按跳过处理
  - **完整鉴权**：多 Key（`DSH_API_KEY`/`DSH_API_KEYS`/`DSH_API_KEYS_FILE`，支持 `key[:tenant]`）、`X-API-Key` 与 `Authorization: Bearer` 双通道、`GET /health` 与 `GET /api/harness/config/effective` 免鉴权、`GET/POST/DELETE /api/harness/settings/api-keys`（仅返回掩码与指纹）
  - **多租户**：`X-Tenant-Id`（缺省 `DSH_DEFAULT_TENANT`）行级隔离会话与事件，跨租户一律 `A0404`
  - **事件治理与导出审计**：`DSH_EVENT_RETENTION_DAYS` 到期归档（`DSH_EVENT_ARCHIVE_DIR`）后清理、`GET /api/sessions/{id}/export`（JSONL）、`GET /api/audit/sessions` 只读分页
  - **可插拔存储**：`StorageBackend`/`StorageRegistry`，`DSH_STORE=sqlite|memory` 功能等价
  - **插件安全**：清单 HMAC-SHA256 验签（`DSH_PLUGIN_REQUIRE_SIGNATURE`/`DSH_PLUGIN_VERIFY_KEYS`）、权限声明与路径沙箱（`DSH_PLUGIN_ENFORCE_PERMISSIONS`）
  - **宿主多实例与热重载**：`DSH_PLUGIN_HOST_INSTANCES` 实例池按插件稳定哈希路由、`DSH_PLUGIN_CONTAINER_MODE=process`、`POST /api/harness/plugins/{id}/reload` 单插件热重载
  - **插件事件流**：`plugin_lifecycle`/`plugin_tool_call` 写入 session_event 并进入桌面 SSE
  - **配置**：新增 `DSH_API_KEY`、`DSH_API_KEYS`、`DSH_API_KEYS_FILE`、`DSH_DEFAULT_TENANT`、`DSH_CORS_ORIGINS`、`DSH_COMPAT_STRICT`、`DSH_TOOL_POLICY`、`DSH_APPROVAL_TIMEOUT_S`、`DSH_APPROVAL_ON_TIMEOUT`、`DSH_EVENT_RETENTION_DAYS`、`DSH_EVENT_ARCHIVE_BEFORE_CLEAN`、`DSH_EVENT_ARCHIVE_DIR`、`DSH_PLUGIN_REQUIRE_SIGNATURE`、`DSH_PLUGIN_VERIFY_KEYS`、`DSH_PLUGIN_ENFORCE_PERMISSIONS`、`DSH_PLUGIN_HOST_INSTANCES`、`DSH_PLUGIN_CONTAINER_MODE`、`DSH_MODELS_FILE`；连接器新增 `DSH_CONNECTOR_TOKEN_KEY`、`DSH_FEISHU_APP_ID/APP_SECRET`、`DSH_WECOM_CORP_ID/CORP_SECRET`、`DSH_DINGTALK_APP_KEY/APP_SECRET`、`DSH_NOTION_CLIENT_ID/CLIENT_SECRET`、`DSH_LINEAR_CLIENT_ID/CLIENT_SECRET` 与各渠道端点/回调覆盖变量
  - **契约冻结**：`CONTRACT_VERSION`、`contracts/VERSION`、`fixtures/index.json` 与 OpenAPI `info.version` 统一为 `1.0.0`
- **更新与修复（P17 收口）**：
  - 桌面流会话身份改为 `sessionId = agentId`，同 `agentId` 多轮复用同一会话（修复此前每轮新建会话、历史无法续接）
  - CORS 允许方法补齐 `PATCH`，修复桌面重命名工作区预检被拦截
  - `RunRegistry` 挂起槽改为 `Approval`/`Question` 枚举，共用挂起/恢复与租户过滤；关闭时拒绝审批并跳过提问
  - runner 判定链：PRE Hook 短路 → 策略（allow/deny/approve）→ 工具执行 → POST Hook；`ask_user_question` 在工具执行前拦截
  - `GET /api/harness/plugins` 统一为桌面数组形态（`data: HarnessPlugin[]`）
  - 产品版本 `0.2.2` → `0.2.3`，`/health`、ready 行与启动日志同步
  - 与 dsh-java 完成端点联调（mock 模型 + 双服务对照），差异项按各自设计保留并记录于发布说明
- **质量**：
  - `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过
  - `cargo test --workspace --all-features` 326 passed
  - 契约校验 76 schema / 180 refs / 35 fixtures / 0 warnings；`generate-openapi.mjs --check` 无差异
  - `sidecar-smoke`：spawn → ready → 鉴权 401/200 → SIGTERM → exit 0
- **依赖**：`dsh-infra` 新增 `aes-gcm 0.10` 与 `base64 0.22`（连接器令牌 AEAD 加密与编码）；这是 0.2.3「不新增第三方依赖」的唯一例外，已登记于 `docs/0.2.3/design.md` §3.8。
- **破坏性变更**：
  - `GET /api/harness/plugins` 响应由 0.2.2 的 `{plugins,hostAvailable}` 对象改为桌面数组信封
  - 桌面流 `sessionId` 固定等于 `agentId`（此前每轮新建会话）
  - `AppState` 新增 `auth`/`cors_origins`/`compat_strict`/`workspace_root`/`policy` 等字段
  - 产品版本号提升为 `0.2.3`
- **已知限制**：DeepSeek 单渠道已完成真实端到端联调（模型发现、桌面契约流式对话、重启后配置保留），其他真实上游未逐一联调，默认仍为 FakeModel；T2 高级域仅降级空态；插件签名为共享密钥 HMAC，容器隔离仅交付 `process`；桌面审批/提问 UI 与 Managed（Java/Rust）拉起已在 `dsh-desktop` 0.2.3 同版本合入并通过 GUI 冒烟，多租户 UI 仍为后续版本。

  **参考源 alpha.4 增量（2026-12-11）**
  - `ToolDescriptor` 新增可选 `environmentMode`（`bound`/`explicit`/`independent`，缺省 equivalent independent），对齐 dsh-java `ToolEnvironmentSupport`；内置 `read_file`=bound，`clock`/`echo`/`ask_user_question`=independent；插件工具默认缺失；纯元数据，注册/调用/审批行为零变化
  - 契约 `contracts/v1/common/tool.schema.json` 与 `enums.schema.json` 增加可选属性与枚举；`CONTRACT_VERSION` 保持 1.0.0，旧载荷与回放不受影响
  - fork inclusive seq / compaction handoff / session-store 原型名防护三项经判定不适用本仓形态，未移植；设计判定见 `docs/0.2.3/design.md` §十六

  **实现收口与文档归档（2026-12-12）**
  - 与 dsh-java 0.2.3 收口节奏对齐：确认 alpha.4 采纳项（工具 `environmentMode` 元数据）已落地并保持零行为变化，fork / compaction handoff / session-store 原型名防护三项不适用判定维持；同日补齐 P19 连接器账号面（7 端点 + 5 Provider + AES-256-GCM 令牌缓存），连接器从 T2 降级面移出，与 dsh-java `dsh-connector-providers` 逐条对齐
  - 全量回归通过：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-features`（326 passed / 0 failed）、契约 `validate.mjs`（76 schema / 180 refs / 35 fixtures / 0 warnings）、`generate-openapi.mjs --check` 无差异
  - 文档口径统一：`llms.txt` 契约统计由 65/149/28 修正为 76/180/35 并补充 `environmentMode`；P19 新增 `aes-gcm`/`base64` 依赖例外登记于 `design.md` §3.8 / `spec.md` 非目标第 5 条 / `AGENTS.md`；产品版本 `0.2.3`、契约版本 `1.0.0` 均不变


## 版本号：0.2.2
- 更新日期：2026-11-29
- 详情：docs/0.2.2/release-v0.2.2-development-notes.md
- 契约版本：1.0.0-draft.1（独立于产品版本）

- **新增**：
  - **插件宿主**：新增 workspace 成员 `dsh-plugin-host`，通过 stdio 上的换行分隔 JSON-RPC 2.0 驱动外部宿主进程；协议版本 `dsh-plugin-host/1`，握手校验 `protocolVersion` 并发送 `notifications/initialized`
  - **生命周期**：`plugin.install` → `plugin.activate` → `plugin.deactivate` → `plugin.status`；本地状态机 `installed/active/inactive/failed`，重复 `activate`/`deactivate` 幂等，`failed` 只能重新 `install` 恢复
  - **工具桥**：宿主工具以 `plugin__{pluginId}__{toolName}` 前缀注册进 `ToolRegistry`；停用即注销；同名冲突跳过并告警；单宿主在途上限 8（`Semaphore`）
  - **Hook**：`ToolHook` 端口 + `PluginHook`，PRE/POST 映射 `hooks/invoke`；超时（默认 2s）/故障 fail-open 为放行；`deny` 短路不执行工具、返回 `conflict`
  - **提示词**：`PromptSource` 端口 + `PromptSet`；宿主 `prompts/register` 通知经 mpsc 转发，按 `(order, 注册序)` 拼接，单段 32 KiB、总量 128 KiB 于字符边界截断；system 消息注入模型请求但不写入会话
  - **崩溃退避重启**：1s/2s/4s/8s/16s→30s 封顶，连续失败 5 次停止；重启后 `plugin.status` 对账恢复工具
  - **HTTP 管理端点**：`POST /api/harness/plugins/install`、`GET /api/harness/plugins`、`POST /api/harness/plugins/{pluginId}/deactivate`；token 或回环限制
  - **配置**：`DSH_PLUGIN_HOST_CMD`、`DSH_PLUGIN_HOST_ARGS`、`DSH_PLUGIN_ROOT`、`DSH_PLUGIN_TOOL_TIMEOUT_MS`、`DSH_PLUGIN_HOST_START_TIMEOUT_MS`、`DSH_PLUGIN_ADMIN_TOKEN`
- **更新**：
  - workspace 版本 `0.2.1` → `0.2.2`
  - `dsh-domain`：`ToolRegistry` 由 `dsh-case` 上移并内部 `Mutex` 化（`register`/`unregister` 取 `&self`）；新增 `PromptSource` 端口
  - `dsh-case`：`execute_tool` 改为「PRE Hook → 执行（`call_async` 优先，回退 `spawn_blocking`）→ POST Hook」；`AgentService` 新增 `with_prompt_source`/`with_tool_hook`
  - `dsh-http`：`AppState` 新增 `plugins`、`plugin_admin_token`；`serve` 改用 `into_make_service_with_connect_info`
  - `dsh-runtime`：可选宿主启动、监督器、关闭编排（停用 → shutdown → 5s → 强杀）；启动日志新增 `plugin_host=`/`plugin_root=`/`plugins=`
- **质量**：
  - `cargo test --workspace --all-features` 140 passed
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过
  - 契约校验 33 schema / 70 refs / 14 fixtures / 0 warnings；`--check` 无差异
  - 新增 `dsh-plugin-host` 单测与集成测试 20 个，含真实 MockHost 子进程全链路与重启对账
- **破坏性变更**：
  - `Tool` 新增默认方法 `call_async`（返回 `None`，同步工具行为不变）
  - `AppState` 增加 `plugins`、`plugin_admin_token` 字段（`dsh-http`）
  - `ToolRegistry::register` 由 `&mut self` 改为 `&self`（不再需要 `let mut registry`）
  - 新增依赖 `tokio` 特性 `io-std`（仅 MockHost）与 workspace 成员 `dsh-plugin-host`
- **已知限制**：DeepSeek 未真实联调；插件事件只记日志不进 SSE；插件宿主需部署方提供，仓库仅含 MockHost；管理端点本版无 `unauthorized` 错误码（沿用 `invalid_request`）；MVP 无审批与多租户

## 版本号：0.2.1
- 更新日期：2026-11-28
- 详情：docs/0.2.1/release-v0.2.1-development-notes.md
- 契约版本：1.0.0-draft.1（独立于产品版本）

- **新增**：
  - **持久化**：新增 `EventLog` 端口（`append`/`append_many`/`list_after`/`last_seq`）与 SQLite 实现；会话投影、消息、事件与运行四表落 `DSH_DB_PATH`（默认 `./data/dsh-rust.db`）
  - **事件回放**：`GET /api/sessions/{sessionId}/events`，支持 `afterSeq`/`limit`（默认 200、上限 1000），会话不存在返回 `not_found`
  - **重启续跑**：进程重启后同一 `sessionId` 复用历史消息，事件 `seq` 跨重启接续
  - **SSE 输出预算**：`DSH_STREAM_BUDGET_BYTES`（默认 8 MiB），超限以唯一终态 `error(stream_budget_exceeded)` 收尾
  - **存储切换**：`DSH_STORE=sqlite|memory`，内存实现保留为回滚通道
  - **契约**：新增 persistence schema/migration、回放端点 schema、错误码 `$defs/errorCode` 与 2 组 fixtures
- **更新**：
  - workspace 版本 `0.2.0` → `0.2.1`
  - `dsh-case`：`AgentService` 注入 `EventLog` 并落 6 类事件；仓储与事件调用统一 `spawn_blocking`；`RunRegistry.finished` 改有序淘汰（保留最近 1024 条）
  - `dsh-http`：`AppState` 增加 `stream_budget_bytes`；新增 `SESSIONS_EVENTS` 路由、DTO 与错误映射
  - `dsh-infra`：新增 `SqliteStore`/`SqliteSessionRepository`/`SqliteEventLog`/`InMemorySessionEventLog`
  - `dsh-types`：新增 `SessionEvent`、`event_type` 常量、`now_rfc3339`、`ErrorCode::StorageUnavailable`/`StreamBudgetExceeded`
  - `dsh-runtime`：SQLite 装配、启动迁移、关闭前有限等待在途 run
- **质量**：
  - `cargo test --workspace --all-features` 87 passed
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过
  - 契约校验 31 schema / 68 refs / 10 fixtures / 0 warnings
  - 新增内存 vs SQLite 事件序列差分测试与重启续跑集成测试
- **破坏性变更**：
  - `AgentService::new` 增加 `EventLog` 参数（`dsh-case`）
  - `AppState` 增加 `stream_budget_bytes` 字段（`dsh-http`）
  - 新增依赖 `rusqlite 0.40`（仅 `dsh-infra`）
- **已知限制**：DeepSeek 未真实联调；工具超时后 `spawn_blocking` 任务不可取消；单 run 事件批量提交使中间事件延迟可回放；事件无留存治理；插件宿主与审批未接入

## 版本号：0.2.0
- 更新日期：2026-11-27
- 详情：docs/0.2.0/release-v0.2.0-development-notes.md
- 契约版本：1.0.0-draft.1（独立于产品版本）

- **新增**：
  - **HTTP/SSE 服务**：`GET /health`、`POST /api/agent/message`、`POST /api/agent/stream`、`POST /api/agent/cancel`（Axum 0.8 + Tokio 1）
  - **ReAct 最小闭环**：`AgentService` 按“模型 → 工具 → 观察 → 再推理”循环，默认 8 步上限；终止原因 `stop`/`length`/`cancelled`/`error`
  - **模型双轨**：`FakeModel`（`echo`/`tool` 脚本，默认）与 `DeepSeekModel`（feature `deepseek`，Chat Completions 最小字段）
  - **工具**：`echo`、`clock`（RFC3339 UTC）、`read_file`（canonicalize 沙箱 + 256 KiB + UTF-8）
  - **SSE**：`chunk`/`tool_call`/`done`/`error`，seq 递增、单终态、keepalive 不占 seq
  - **取消**：按 `runId`/`agentId` 取消，完成后重复取消返回终态
  - **契约**：新增 4 组运行时导出 fixtures；`generate-openapi.mjs` 生成 `v1/openapi.yaml` 并纳入 CI
  - **文档**：`docs/0.2.0` 四件套、README 中英更新
- **更新**：
  - workspace 版本 `0.1.0` → `0.2.0`
  - `dsh-types` 引入 serde/serde_json：`ContentBlock`/`ToolDescriptor`/`Error`/`Id` 支持契约序列化；`JsonSchema` 由字符串改为 JSON 对象；新增 `JsonValue`、`ToolCallRequest`、`ErrorCode::InvalidResponse`
  - `dsh-domain` 新增 `ModelPort`/`Tool`/`RunEvent`/`RunStatus`/`FinishReason`；`Session` 增加消息历史与活动运行
  - `dsh-http` 由“仅常量”升级为完整接入层（DTO、路由、错误映射、SSE、traceId、serve）
  - CI 增加 `--all-features` 检查与 openapi 再生成校验
- **质量**：
  - `cargo test --workspace --all-features` 51 passed
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过
  - 契约校验 29 schema / 52 refs / 8 fixtures / 0 warnings
- **破坏性变更**：
  - `dsh-types`/`dsh-http` 不再零依赖
  - `JsonSchema` 类型变更（字符串 → JSON 值）
  - `Session` 新增字段（构造 `Session::new` 不变）
- **已知限制**：DeepSeek 未真实联调；事件日志未暴露 HTTP；会话/运行为内存态；无鉴权与插件宿主

## 版本号：0.1.0
- 更新日期：2026-11-27
- 详情：docs/0.1.0/release-v0.1.0-development-notes.md
- 契约版本：1.0.0-draft.1（独立于产品版本）

- **新增**：
  - **Cargo workspace 骨架**：成员 `crates/{dsh-types,dsh-domain,dsh-case,dsh-http,dsh-infra}` 与 `apps/dsh-runtime`；统一 `[workspace.package]`（edition 2024 / MSRV 1.85 / MIT）与 `[workspace.dependencies]`
  - **dsh-types**：`ContentBlock`（文本块）、`ToolDescriptor` + `JsonSchema`、受限标识符 `Id` 与 `AgentId`/`SessionId`/`RunId`/`ToolCallId`、统一错误模型 `Error`/`ErrorCode`（7 个稳定码）、`CONTRACT_VERSION = "1.0.0-draft.1"`
  - **dsh-domain**：`Session` 聚合骨架、`SessionRepository` 端口（`load`/`save`，同步签名）
  - **dsh-case**：`RunRequest` 校验（空白文本 → `invalid_request`）、`RunAgent::ensure_session`（读-建-存）
  - **dsh-http**：7 条路由常量（`/health`、`/api/agent/{message,stream,cancel}`、`/api/harness/plugins/{install,activate,status}`）与 `SSE_KEEPALIVE`
  - **dsh-infra**：`InMemorySessionRepository`（进程内、覆盖写、锁中毒映射 `internal`）
  - **apps/dsh-runtime**：装配与自检入口，输出版本、契约版本、核心路由与会话空态
  - **contracts**：`v1` 草案（29 schema / 46 refs）、4 组手写 fixtures、`tools`（validate/record/replay/diff）、`policy`（兼容/版本/废弃）
  - **工程文档**：`README.md` + `README.en.md`、`AGENTS.md`、`llms.txt`、`docs/0.1.0/` 四件套（spec/design/tasks/release notes）
- **质量**：
  - workspace lints：`unsafe_code = "forbid"`、`dbg_macro = "deny"`
  - CI 两个 job（rust: fmt/clippy/test；contracts: validate），与本地命令一致
  - 单元测试 11 个（types 7、case 2、http 1、infra 1），四条门禁全部通过
- **更新**：
  - README 由两行简介扩展为完整的项目说明（定位、快速开始、分层、契约、门禁、路线图），并新增英文副本
- **已知限制**：
  - 无 HTTP 服务、无模型调用、无 ReAct、无插件宿主、无持久化、无鉴权与审批
  - 契约 `v1` 为草案，尚未从 Java 基线录制；`SessionRepository` 为同步端口
- **依赖**：无新增第三方依赖；无新增数据库表