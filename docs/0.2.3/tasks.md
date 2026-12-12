# DeepSeek Harness Rust v0.2.3 任务清单：桌面接入 + 能力补全

> 依赖：0.2.2 ｜ 覆盖：`spec.md` §2–§8（验收 A1–A24）｜ 状态：P1–P19 已完成（三仓协同收口 + 连接器同步）
>
> **范围声明**：本版吸收原 0.2.4 与「后续」的全部已知范围——审批矩阵、人工介入、完整鉴权、多租户、事件治理、可插拔存储、插件安全、宿主多实例/热重载、会话导出审计、插件事件流扩展、契约冻结 1.0.0。不再保留独立的 0.2.4 / 后续版本。
>
> **范围边界（强制）**：不改桌面端的**兼容面**（HTTP/SSE/DTO 形态）；Managed sidecar 拉起/终止逻辑、审批/提问 UI 消费端在 `dsh-desktop` 仓库 0.2.3 协同（见 `spec.md` §7，不由本仓库提交）。不新增第三方依赖（CLI 手写 `std::env::args()`，envelope/CORS 手写）；**唯一例外**为 P19 连接器令牌加密的 `aes-gcm` + `base64`（仅 `dsh-infra`，见 `design.md` §3.8）；`contracts/v1` 既有 schema/字段不得修改，兼容面与扩展全部以**新增**实现；分层不变 `http → case → domain → types`。

## 阶段总览

| 阶段 | 内容 | 出口 | 状态 |
| --- | --- | --- | --- |
| P1 | 契约与 fixtures（桌面兼容面） | `validate.mjs` 0 警告、`generate-openapi --check` 无差异 | 已完成 |
| P2 | 兼容层骨架（信封/错误码/CORS/健康/鉴权中间件） | 桌面 `readHealth` 通过 | 已完成 |
| P3 | 会话与消息只读面 + 租户隔离基础 | A2/A5 通过 | 已完成 |
| P4 | 对话面（SSE profile + 取消） | A3/A4 通过 | 已完成 |
| P5 | 插件页 + 降级面 + API Key | A6/A7/A8 通过 | 已完成 |
| **P6** | **Sidecar 托管契约（CLI/ready/SIGTERM/退出码/smoke）** | A10/A11/A12 通过 | **已完成** |
| P7 | 审批与权限矩阵（策略/审批单/挂起恢复） | A13 通过 | 已完成 |
| P8 | 人工介入（question 事件/回答端点） | A14 通过 | 已完成 |
| P9 | 完整鉴权（多 key/Bearer/白名单） | A15 通过 | 已完成 |
| P10 | 多租户（tenant 提取/行级隔离） | A16 通过 | 已完成 |
| P11 | 事件归档/清理 + 会话导出/审计 | A17/A18 通过 | 已完成 |
| P12 | 可插拔存储后端 | A19 通过 | 已完成 |
| P13 | 插件安全（签名/沙箱/权限声明） | A20 通过 | 已完成 |
| P14 | 宿主多实例/容器隔离 + 热重载细粒度 | A21 通过 | 已完成 |
| P15 | 插件事件流扩展（session_event + SSE） | A22 通过 | 已完成 |
| P16 | 契约冻结（全量 fixture + `CONTRACT_VERSION`→1.0.0） | A23 通过 | 已完成 |
| P17 | 文档、README、全量回归 + 两仓协同发布 | A9 与门禁全绿 | 已完成（三仓协同收口） |
| P18 | 运行时模型设置（渠道 CRUD/激活/发现 + JSON 落盘） | 模型页全链路通过 | 已完成 |

> **并行提示**：P6 已完成可先行联调；P9（鉴权）/P10（多租户）是横切关注点，建议在 P2 骨架后尽早插入，避免后续端点返工；P11–P15 相对独立可并行；P16 必须等 P1–P15 全绿后收口；P17 最后，且依赖 `dsh-desktop` 协同变更（已完成）。

---

## P1 契约增量

> **已完成。** 桌面 SSE 事件由 `compat/sse_profile` 单测覆盖；`http/desktop` fixtures 收录 001-config-effective、002-sessions、003-session-messages、004-plugins。

- [x] `contracts/v1/http/desktop/`：新增 `envelope`、`session-summary`、`conversation-message`、`harness-plugin`、`config-effective` schema；验收：字段与 `dsh-desktop/src/types.ts` 对齐
- [x] `contracts/v1/http/desktop/agent-stream.request.schema.json`：桌面形态请求体（`agentId`+`message`，可选 `channelCode/cwd/approvalMode/reasoningEffort/images/sandboxRoots`）；验收：与原生并存不冲突
- [x] `contracts/v1/openapi.yaml`：新增 `config/effective`、`console/sessions`、`console/sessions/{id}/messages`、`plugins`（桌面形态）、`/api/agent/{agentId}/cancel`；验收：`generate-openapi.mjs --check` 无差异
- [x] `contracts/fixtures/http/desktop/`：`001-config-effective`、`002-sessions`、`003-session-messages`、`004-plugins`；`fixtures/index.json` 同步；验收：`validate.mjs` 通过

## P2 兼容层骨架

> **已完成。** 信封/错误码/CORS/鉴权/降级头与配置项均已落地并有集成测试。

- [x] 新增 `crates/dsh-http/src/compat/mod.rs`：`envelope(data)`/`envelope_error(code,info)`、错误码映射表、`X-DSH-Degraded` 标记；验收：单测覆盖全部错误码
- [x] 新增 `compat/dto.rs`：桌面 DTO（`SessionSummary`、`ConversationMessage`、`HarnessPlugin`、`ModelSetting`）；验收：序列化字段名与桌面 `types.ts` 一致
- [x] `router.rs`：挂载 `compat::desktop` 路由与 `/api/harness` 兜底（`DSH_COMPAT_STRICT=1` 关闭）；验收：未知 `/api/harness/x` 返回空态 + 降级头
- [x] CORS 中间件（手写）：预检 204、回显 origin、允许 `X-API-Key`/`Authorization`/`X-Tenant-Id`；验收：集成测试断言响应头
- [x] `GET /api/harness/config/effective`：返回 `{version, contractVersion, runtime:"dsh-rust", capabilities:[...]}`；验收：桌面 `readHealth` 返回 true
- [x] `AppState`/`Config` 新增 `DSH_API_KEY`、`DSH_CORS_ORIGINS`、`DSH_COMPAT_STRICT`，启动日志加 `desktop_compat`、`api_key_set`；验收：非法值报变量名，密钥不落日志
- [x] `error.rs`：桌面形态 401 分支（`A0401`）；验收：无 key 401、正确 key 200、`/health` 免鉴权

## P3 会话与消息只读面 + 租户隔离基础

> **已完成。** 迁移 `0002-session-tenant` 已落地；`AgentService::list_sessions` 增加 offset。

- [x] `GET /api/harness/console/sessions?limit&offset`：投影 `SessionSummary[]`（标题 40 字、`lastMessage` 80 字、RFC3339 时间）；验收：空库 `[]`，越界参数按默认值
- [x] `GET /api/harness/console/sessions/{id}/messages`：投影 `ConversationMessage[]`；验收：未知会话 `A0404`，顺序与原生回放一致
- [x] `agentId ↔ sessionId` 约定（`sessionId = agentId`）；验收：同 agentId 连续两轮落同一会话
- [x] 引入 `TenantContext`（默认 `default`），Repository 查询开始带 `tenant_id` 条件（为 P10 铺垫）；验收：现有测试全绿
- [x] 单测 + 集成测试；验收：`cargo test -p dsh-http` 通过

## P4 对话面

> **已完成。** `RunEvent::Started` 仅服务桌面 profile；原生 `sse::encode` 跳过，0.2.2 事件序列不变。

- [x] `POST /api/agent/stream` 分流：`serde_json::Value` 探测 `message`/`content` 后分别反序列化；验收：原生契约测试不变，桌面体可解析
- [x] 新增 `compat/sse_profile.rs`：`RunEvent → meta/chunk/step_break/tool_result/done/error`，`done` 带 `sessionId/runId/finishReason/usage`；验收：逐事件单测
- [x] 复用 `SseStream` 预算/keepalive/单终态；验收：超预算仍以 `error(stream_budget_exceeded)` 收尾
- [x] `POST /api/agent/{agentId}/cancel`：经 `agent_runs`（`agentId→runId`）映射到 `RunRegistry::cancel`；未命中 `A0404`；验收：流式中停止，服务端 run 结束
- [x] 流结束清理 `agent_runs`（成功/失败/取消三路径）；验收：内存不增长
- [x] 集成测试：桌面体 → 断言事件序列 `meta → chunk* → step_break → tool_result → done`

## P5 插件页与降级面

> **已完成。** 按 0.2.3 决策：`GET /api/harness/plugins` 统一为桌面数组形态，0.2.2 原生对象形态与相关测试已同步更新（见 `contracts/CHANGELOG.md` Changed）。

- [x] `GET /api/harness/plugins`（桌面形态）：状态映射 `installed→REGISTERED/active→ACTIVE/inactive→DISABLED/failed→FAILED`，宿主不可用 `[]`；验收：与桌面 `HarnessPlugin[]` 对齐（0.2.3 兼容性收口）
- [x] 插件动作映射：`activate`/`enable`→`activate`、`disable`→`deactivate`、`uninstall`/`analyze-*`→`A0400`+中文提示；验收：状态变更生效
- [x] `/api/harness/approvals/runtime/pending`、`/api/harness/questions/runtime/pending` → `[]`（P7/P8 实现真实逻辑）；验收：桌面轮询无错误
- [x] T1：`/api/agent/workspaces` CRUD（白名单内）、`/api/harness/settings/models*` 设置面（P5 交付只读，P18 已升级为运行时读写）；验收：桌面设置页不白屏
- [x] T2 兜底覆盖：bots/digital-humans/devices/channels/collaboration → 空态 + `X-DSH-Degraded`；验收：逐路径集成测试（连接器已于 P19 真实实现并移出该面）

## P6 Sidecar 托管契约

> 与 P2–P5 可并行；本阶段全部在 `dsh-rust` 仓库内，不依赖兼容面。**本阶段已完成（rust 侧）。**

- [x] **CLI 解析**（`apps/dsh-runtime/src/cli.rs`）：手写 `std::env::args()`，支持 `--version`/`--help`/`--bind`/`--api-key`/`--data-dir`；未知参数中文报错 + exit 2；单测覆盖各分支
- [x] **`--version`/`--help` 立即退出**：同步 `fn main` 先解析，命中 `exit(0)`，不建运行时；当前输出 `dsh-runtime 0.2.3`
- [x] **参数覆盖**：经 `config::EnvOverrides` + `Config::from_env_with`（**未用 `set_var`**——workspace `unsafe_code="forbid"`）；`--data-dir <d>` 展开为 DB + 插件根
- [x] **SIGTERM 监听**：Unix `tokio::select!` 同时等 `ctrl_c()` + `signal(terminate())`，Windows 仅 `ctrl_c`
- [x] **ready 行**：main 自行 `bind` → stdout 单行 JSON → `serve_with_listener`；tracing 强制 stderr 保证 ready 为首行
- [x] **退出码**：配置/绑定错误 exit 1；未知参数 exit 2；优雅关闭 exit 0
- [x] **`sidecar-smoke`**（`apps/dsh-runtime/tests/sidecar_smoke.rs`，`#![cfg(unix)]`）：spawn → ready → `/health` 200 → 受保护端点 401/200 → SIGTERM → exit 0
- [x] smoke 补充：启用 MockHost 后断言「无孤儿插件进程」（`pgrep -P` 记录宿主 pid，退出后 `kill -0` 校验已回收）；P9 鉴权中间件接入后补 401 断言（A10/A11 完整覆盖）

## P7 审批与权限矩阵

> **已完成。** 详细设计见 `design.md` §五、验收细则见 `spec.md` §6.1（A13）。判定链：静态 Hook 短路 → 策略 → 挂起/恢复。未配置策略时 `default=allow`，0.2.2 行为不变。桌面实际 `resolve` 路径与设计文档 `approve|reject` 路径同时保留。

- [x] `dsh-types`：新增 `policy` 模块——`ToolPolicy{rules,default=allow}`、`PolicyRule{tool,action,arguments?,reason?}`、`PolicyAction`、`TimeoutAction`、`PolicyCondition{path,equals?,prefix?}`、`PolicyDecision`、`ApprovalStatus`、`ApprovalDecision`、`ApprovalTicket{id,session_id,...}`；`ToolPolicy::evaluate` 支持 `*` 通配与参数条件（首个匹配生效）；验收：类型单测覆盖通配/参数条件/默认放行
- [x] 契约：新增 `v1/http/desktop/approval.schema.json`、`approvals.response.schema.json`、`policies.response.schema.json`、`v1/policy/tool-policy.schema.json`；新增 fixtures `http/desktop/005-approvals`、`006-policies` 并登记 `fixtures/index.json`；`generate-openapi.mjs` 模板补 approvals/policies 路径；验收：`validate.mjs` 0 warning、`generate-openapi --check` 无差异
- [x] `dsh-case`：新增 `ToolPolicyRuntime{policy:RwLock<ToolPolicy>, approval_timeout, on_timeout}` 与 `AgentService::with_tool_policy`；验收：snapshot/replace 单测
- [x] `dsh-case`：`RunRegistry` 新增 `suspended`（`run_id → oneshot::Sender<ApprovalDecision>`）与 `approvals` 表，提供 `suspend`/`resolve_approval`/`pending_approvals`/`deny_all_suspended`，`RunRegistration::drop` 清理挂起槽与待决审批单；验收：挂起→批准/拒绝、重复决策、租户过滤、drop 清理单测
- [x] `dsh-case`：runner 判定链「PRE Hook → 策略 → 执行体 → POST Hook」；`approve` 时生成审批单并 `sink.emit(ApprovalRequired)`，`tokio::select!` 等待审批/取消/超时；批准可用修改后参数，拒绝记 `conflict`，取消记 `cancelled`，超时按 `on_timeout`（默认 deny）；验收：单测覆盖 allow/deny/approve 三分支及批准/拒绝/超时/取消四路径
- [x] 事件：`RunEvent::ApprovalRequired{approval_id,run_id,tool_name,arguments,policy}`；原生 `sse::encode` 跳过，桌面 `sse_profile` 映射为 `approval`（`approvalId/runId/toolName/arguments/policy`）；验收：`sse_profile` 单测逐字段断言
- [x] `dsh-http`：`GET /api/harness/approvals/runtime/pending` 返回真实待审批数组（替换空数组）；`POST /api/harness/approvals/runtime/{approvalId}/resolve`（桌面实际路径，verdict `ALLOW_ONCE|ALLOW_SESSION|DENY|CANCEL`）；同时保留 `POST /api/harness/approvals/{id}/approve|reject`（设计路径，approve 可带参数）；验收：集成测试「命中策略 → 挂起 → 批准恢复 / 拒绝终止 / 未知 id A0404 / 重复决策 A0409」
- [x] 策略管理：`GET/PUT /api/harness/settings/policies`（需 `DSH_PLUGIN_ADMIN_TOKEN` 或回环）；`AppState` 注入 `Arc<ToolPolicyRuntime>`；验收：非法 JSON `A0400`、未启用 `A0503`
- [x] 配置：`DSH_TOOL_POLICY`（JSON 路径，读取/解析失败启动非零退出）、`DSH_APPROVAL_TIMEOUT_S`（默认 300，0 非法）、`DSH_APPROVAL_ON_TIMEOUT`（`allow|deny`，默认 deny）；启动日志加 `tool_policy_rules`/`approval_timeout_s`；验收：非法策略启动报错
- [x] 关闭：在途挂起按 deny 处理（`deny_all_suspended`），置于插件退停与 run 排空之前；验收：挂起中的 run 不卡死、能正常收尾
- [x] 文档收口：更新 `docs/0.2.3/tasks.md` 勾选、`design.md` §五实现备注、`contracts/CHANGELOG.md` Added；验收：门禁全绿（clippy `-D warnings`、全量 `cargo test`、validate、openapi check）

## P8 人工介入（提问）

> **已完成。** 详细设计见 `design.md` §六。触发方式采用桌面真实的 `ask_user_question` 工具拦截；提问与审批共用挂起槽（枚举区分）；回答/跳过均作为工具成功结果让 run 继续，超时按跳过处理。

- [x] `dsh-types`：新增 `Question` 类型与 `QuestionAsked` 事件；验收：契约 schema + fixtures
- [x] `dsh-case`：模型推理中可发起 question，run 阻塞等待（与审批共用挂起槽，区分 `approval`/`question`）；验收：单测
- [x] `dsh-http`：`GET /api/harness/questions/runtime/pending`、`POST /api/harness/questions/{id}/answer`、`POST /api/harness/questions/{id}/skip`；验收：集成测试「提问 → 回答 → 继续」
- [x] SSE 新增 `question` 事件；超时未答按策略默认值；验收：回放 fixture 通过

## P9 完整鉴权

> **已完成。** 实现见 `crates/dsh-http/src/auth.rs` 与 `compat/api_keys.rs`；`AuthConfig` 运行期可变，响应只返回掩码与指纹。

- [x] `DSH_API_KEY` 支持逗号分隔多值；内存 key 存储（受限文件可选持久化 `DSH_API_KEYS_FILE`）；key 不落日志、不落普通存储
- [x] 管理端点 `GET/POST/DELETE /api/harness/settings/api-keys`（需 `DSH_PLUGIN_ADMIN_TOKEN` 或回环）增删 key；验收：集成测试增删查
- [x] 中间件同时校验 `X-API-Key` 与 `Authorization: Bearer`；免鉴权白名单 `GET /health`、`GET /api/harness/config/effective`；错误 key `401 + A0401`；验收：单测 + 集成
- [x] 未配置 `DSH_API_KEY` 时不校验（0.2.2 行为不变）；验收：既有 External 测试全绿
- [x] 与 `DSH_PLUGIN_ADMIN_TOKEN` 职责分离文档化；验收：`sidecar-smoke` 补 401 断言（A10）

## P10 多租户隔离

> **已完成。** 事件表迁移 `0003-event-tenant`；会话与事件查询均强制租户条件，跨租户 `not_found`。插件宿主为进程级全局资源，本版没有持久化「插件配置」表，故无租户维度数据可隔离。

- [x] `tenant_id` 提取：`X-Tenant-Id` 头（External）或 Managed 注入（`DSH_DEFAULT_TENANT`），缺失归 `default`；`TenantContext` 透传至 case 层
- [x] Repository trait 方法签名增加 `tenant_id`；`SqliteSessionRepository`/`SqliteEventLog` 所有查询强制带 `tenant_id` 条件（0.2.2 无租户调用传 `default` 保持兼容）；验收：迁移加 `tenant_id` 列（默认 `default`），既有数据不丢
- [x] 跨租户访问一律 `A0404`（不泄露存在性）；验收：集成测试断言跨租户会话/事件互不可见（插件配置为宿主全局，无持久化行可隔离）
- [x] sidecar smoke + 桌面联调验证单租户场景不受影响

## P11 事件归档/清理 + 会话导出/审计

> **已完成。** `EventMaintenance` 支持 SQLite/内存；后台每小时执行，归档失败不删除。导出/审计端点见 `crates/dsh-http/src/audit.rs`。

- [x] 配置：`DSH_EVENT_RETENTION_DAYS`、`DSH_EVENT_ARCHIVE_BEFORE_CLEAN`、`DSH_EVENT_ARCHIVE_DIR`；验收：非法值启动报错
- [x] 后台任务（tokio interval）：扫描超期已结束 run 的事件 → 归档写 `<archive_dir>/<tenant>/<date>.jsonl` → 删除原行；不归档则直接删；验收：集成测试构造旧事件断言清理后 DB 行数下降、归档文件可读
- [x] 归档不影响在途 run；清理失败告警 + 重试不阻断服务；验收
- [x] `GET /api/sessions/{id}/export?format=jsonl` 流式导出；`GET /api/audit/sessions` 只读分页（时间/租户过滤）；验收：导出内容与回放一致，审计受鉴权+租户约束

## P12 可插拔存储后端

> **已完成。** `StorageBackend`/`StorageRegistry` 在 `dsh-infra`；`DSH_STORE` 从注册表选择，内置 sqlite/memory。

- [x] 抽象 `StorageBackend` trait（`open(config) -> (Arc<SessionRepository>, Arc<EventLog>)`），`dsh-runtime` 按 `DSH_STORE` 从注册表选实现；验收：`sqlite`/`memory` 切换功能等价
- [x] 同一份集成测试用例跑两种后端（参数化）；验收：`cargo test --workspace` 全绿
- [x] 预留扩展点文档（新增后端实现 trait 并注册即可）；验收：`dsh-domain` 不依赖具体后端

## P13 插件安全

> **已完成。** 受「不新增依赖」约束，验签采用 HMAC-SHA256 共享密钥（接口保持，可后续替换为非对称）；路径沙箱在 `dsh-plugin-host::security` 内实现等价前缀白名单。

- [x] 清单签名：manifest 可选 `signature`；`DSH_PLUGIN_VERIFY_KEYS`（验证密钥列表）验签；`DSH_PLUGIN_REQUIRE_SIGNATURE=1` 时无签名/验签失败拒绝加载记 `failed`；验收：集成测试（自制签名/篡改 fixture）
- [x] 权限声明：manifest `permissions`（允许的 tool/路径/网络）；宿主调用前校验，越权拒绝并记审计（`DSH_PLUGIN_ENFORCE_PERMISSIONS=1` 启用）；缺失取最小权限；验收：越权调用被拦截
- [x] 文件类工具路径参数经等价沙箱前缀校验（`dsh-plugin-host` 不依赖 `dsh-infra`，实现同语义白名单）；验收：路径越界拦截
- [x] 安全事件进审计日志；验收：`audit=true` 结构化日志可查

## P14 宿主多实例/容器隔离 + 热重载

> **已完成。** 实例池内置于 `PluginHostService`（`Vec<HostInstance>`），按插件 ID 稳定哈希路由；`reconnect_with` 仅重建退出实例；热重载不重启宿主。

- [x] `PluginHostSupervisor` 升级为实例池：`DSH_PLUGIN_HOST_INSTANCES`（默认 1），按插件路由到实例；验收：多实例下插件调用路由正确
- [x] `container_mode`：本版交付 `process`（每实例独立子进程），预留 `container` 接口不实现；验收：配置校验（非法/`docker` 启动报错）
- [x] 单实例崩溃按 0.2.2 退避重启，不影响其它实例在途调用；验收：`is_alive` 全存活判定 + 仅重连退出实例（监督器既有测试覆盖退避）
- [x] `POST /api/harness/plugins/{id}/reload`：停用 → 重载清单 → 激活，不重启宿主、不影响其它插件；重载期间该插件新调用不可用，在途等待 `tool_timeout`；验收：集成测试

## P15 插件事件流扩展

> **已完成。** `plugin_tool_call` 写入业务会话事件流；`plugin_lifecycle` 写入保留会话 `plugin-lifecycle`（不创建会话行）。原生 SSE 契约不变，桌面 `sse_profile` 新增 `plugin_tool_call`。

- [x] 新增事件类型：`plugin_lifecycle`（installed/activated/deactivated/reloaded/failed）、`plugin_tool_call`（start/result）；写入 `session_event`；验收：迁移/存储支持
- [x] 扩展 SSE：新事件名输出，原生 `sse::encode` 不变；桌面 profile 按需映射或忽略；验收：原生契约测试不变
- [x] 契约 schema + fixtures 录入 `contracts/v1`，纳入 `validate.mjs` 与 `contract_replay.rs`；验收：回放通过

## P16 契约冻结 1.0.0

> **已完成。** `CONTRACT_VERSION`、`contracts/VERSION`、`fixtures/index.json`、OpenAPI `info.version` 统一为 `1.0.0`；新增审计/导出/API Key/插件重载 schema 与 fixtures，`validate.mjs`、`generate-openapi --check`、`contract_replay.rs` 全绿。

- [x] P1–P15 全部新增契约（桌面兼容、审批/提问、插件事件扩展）录制全量 fixtures 并通过 `validate.mjs` + `contract_replay.rs`
- [x] `CONTRACT_VERSION` 从 `1.0.0-draft.1` 升为 `1.0.0`（`dsh-types` + ready 行 + `/health` + `config/effective` 同步）
- [x] 既有 schema/字段不变、原生端点双轨并存的回归断言；验收：0.2.1/0.2.2 契约测试全绿
- [x] 升版为收口动作：P1–P15 全绿 + 门禁全绿后方可执行；升版前不发版

## P17 文档与回归

- [x] `README.md`/`README.en.md`：新增「与 dsh-desktop 联用」章节（启动顺序、`DSH_AGENT_URL`、鉴权、能力边界）、完整配置表、路线图合并 0.2.3
- [x] `docs/0.2.3/`：补 `release-notes-v0.2.3.md`（含英文版）与 `release-v0.2.3-development-notes.md`
- [x] `AGENTS.md`/`llms.txt`：补充兼容面约定、双契约分流、事件白名单、`/api/harness` 兜底范围、新增能力的分层约束
- [x] 版本号 `0.2.2` → `0.2.3`；`/health` 与 `config/effective` 同步（P16 已升 contractVersion）
- [x] `CHANGELOG.md` 记录本版全部变更
- [x] 端点联调：与 dsh-java 对照健康/会话/SSE/审批/鉴权，修复桌面会话复用与 CORS `PATCH`
- [x] 与 `dsh-desktop` 协同发布确认（Managed 拉起 + 审批/提问 UI 合入）
  - 已确认：`dsh-desktop` 0.2.3 具备审批/提问 UI（`RuntimeApproval`、`questions/runtime`）与 External 接入
  - 已完成（desktop 侧）：`RuntimeHandle::ManagedRust`，`--bind/--api-key/--data-dir` + stdout ready 行（5s 超时回退 `config/effective`）+ SIGTERM ≤10s → SIGKILL；`agent-runtime.json` 清理与 `probe_pid` 识别 `dsh-runtime`
  - 已完成（打包）：`resources/agent/dsh-runtime` 资源映射、`npm run agent:rust` 纳入 `agent:prepare`、CI 检出并构建 `dsh-rust`
  - 协同决策：桌面 Managed 默认仍为 Java JAR（连接器 / EMIS / Bot / 数字人由 dsh-java 实现）；`DSH_AGENT_RUNTIME=rust` / `DSH_RUST_BIN` 显式启用本 sidecar，Java 运行时 / JAR 缺失时自动回退 Rust
  - 已完成冒烟：dev 构建 ManagedRust 拉起 → 对话 → `clock` 审批挂起 → `ALLOW_ONCE` 恢复 → `done` → 正常退出无孤儿进程（证据：`dsh-desktop/tests/evidence/gui-managed-rust-smoke.json`）
  - 冒烟修复：macOS 正常退出只触发 `RunEvent::Exit`，桌面已在该事件兜底调用 `shutdown_runtime`，sidecar 收到 SIGTERM 并优雅退出

## P18 运行时模型设置

- [x] 契约：新增 `model-save/model-active/model-discover` request、`model-setting.response`、`model-discovery.response` schema 与 fixtures `013`–`016`；OpenAPI 重新生成
- [x] 领域：`ModelChannel`/`ModelsSnapshot` 与 `ModelFactory`/`ModelDiscovery`/`ModelStore` 端口
- [x] 用例：`ModelRuntime` 实现 `ModelPort` 热切换；保存/启用/删除规则（生成 channelCode、默认 provider/protocol、自动激活、禁用/删除后晋升、无可用渠道置空）
- [x] 基础设施：去掉 `deepseek` feature gate、`OpenAiCompatibleModel`、`RuntimeModelFactory`、`HttpModelDiscovery`（openai/anthropic/ollama）、`JsonModelStore`（原子写 + Unix 0600）
- [x] HTTP：`GET/POST /settings/models`、`POST /active`、`POST /discover`、`DELETE /{channelCode}`、`GET /runtime/models`
- [x] 装配：`DSH_MODELS_FILE`（默认数据库同目录 `models.json`）、首启种子渠道、同一个 `Arc<ModelRuntime>` 注入 `AgentService` 与 `AppState`
- [x] 文档：README/发布说明/开发说明/AGENTS 更新「启动环境仅决定种子渠道」与热切换语义
- [x] 验收：`cargo test --workspace --all-features` 326 passed（含 alpha.4 增量与 P19 连接器）；契约 76 schema / 180 refs / 35 fixtures

---

## 验收与门禁

| # | 项 | 判定 |
| --- | --- | --- |
| 1 | `cargo fmt --all --check` | 通过 |
| 2 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | 通过 |
| 3 | `cargo test --workspace --all-features` | 全绿，326 passed（0.2.3 收口 + alpha.4 增量 + P19 连接器） |
| 4 | `node contracts/tools/validate.mjs` | 0 警告 |
| 5 | `node contracts/tools/generate-openapi.mjs --check` | 无差异 |
| 6 | 原生契约不回退 | 0.2.1/0.2.2 契约用例全绿 |
| 7 | 手工 A1–A23（见 `spec.md` §6） | 全部通过并记录证据 |
| 8 | `sidecar-smoke` 冒烟（Unix） | spawn → ready → 鉴权 401/200 → SIGTERM → exit 0 → 无孤儿进程（P9 补全 401） |
| 9 | 契约冻结 | P16 完成后 `CONTRACT_VERSION = "1.0.0"` 且回放全绿 |
| 10 | 分层不变 | `cargo tree -p dsh-domain` 无 tokio/axum/rusqlite |

## 依赖关系

```text
P1 ─► P2 ─┬─► P3 ─┐
          ├─► P4 ─┤
          ├─► P5 ─┤
          ├─► P9 ─┼─►（横切：鉴权，P2 后尽早插入，影响后续端点）
          └─► P10─┘（横切：多租户，P3 基础上推进）

P6（已完成，与上述并行）

P7 ─► P8（共享挂起机制）

P11 ──┐
P12 ──┤
P13 ──┤（相对独立，可并行）
P14 ──┤
P15 ──┘

P1–P15 全绿 ─► P16（契约冻结 1.0.0）─► P17（文档/回归/发布）
```

P4 依赖 P2 的信封与错误码；P5 的鉴权项与 P2 共享中间件；P9/P10 为横切关注点建议在 P2 后尽早插入；P7/P8 共享挂起/恢复机制；P11–P15 相对独立；P16 必须等 P1–P15 全绿后收口；P17 最后执行。

---

## 10. 参考源 alpha.4 增量（迭代四，2026-12-11）

> 基线：参考工程 `deepseek-harness` 已同步至 `dsh-v0.2.3-alpha.4`（`da0d984253`）。设计判定见 `design.md` §十六，验收口径见 `spec.md` §九。

- [x] 适用性判定：fork/compaction/session-store 原型防护三项在本仓无对应组件，判定不移植；只采纳工具 `environmentMode` 元数据
- [x] `dsh-types` 新增 `ToolEnvironmentMode`（bound/explicit/independent）与 `ToolDescriptor.environment_mode` 可选字段；`new()` 默认缺失、`with_environment_mode()` 显式声明
- [x] 内置工具声明：`read_file` = bound；`ask_user_question`/`echo`/`clock` = independent；注册表注册与调用行为零变化
- [x] 契约 `contracts/v1/common/tool.schema.json` 与 `enums.schema.json` 补可选属性与枚举；`CONTRACT_VERSION` 保持 1.0.0
- [x] 单测：默认缺失、显式声明、小写序列化、未知值默认分支
- [x] 门禁通过：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-features`（326 passed / 0 failed）、`node contracts/tools/validate.mjs`（0 警告）、`node contracts/tools/generate-openapi.mjs --check`（无差异）

## 11. 实现收口与文档核对（迭代四收口，2026-12-12）

> 与 dsh-java 0.2.3 同日「实现收口与设计文件归档」对齐；本仓无设计文件归档项，收口聚焦复核与口径统一。

- [x] 复核 alpha.4 唯一采纳项（`environmentMode` 元数据）零行为变化；三项不适用判定维持。
- [x] 全量门禁复核：326 tests / 0 failed、clippy `-D warnings`、fmt、契约 validate 0 警告、openapi `--check` 无差异。
- [x] 同日补齐 P19 连接器账号面（7 端点 / 5 Provider / AES-256-GCM 令牌缓存），连接器从 T2 降级面移出（见 P19）。
- [x] 文档口径统一：`CHANGELOG.md` DeepSeek 单渠道联调结论、`llms.txt` 契约统计 76/180/35 与 `environmentMode` 说明、中英发布说明与开发说明收口记录。
- [x] 版本不变：`0.2.3` / 契约 `1.0.0`；P19 的 `aes-gcm`/`base64` 为唯一依赖例外（仅 `dsh-infra`），无数据库表变更。

## P19 连接器账号（同步 dsh-java 0.2.3 `plugins/dsh-connector-providers`）

> 设计见 `design.md` §3.8。目标：Rust sidecar 提供与 Java 插件等价的连接器账号能力，桌面「扩展 → 连接器」在 `DSH_AGENT_RUNTIME=rust` 下不再空白。

- [x] 契约：新增 `connector-diagnostic` / `connector-account-status` / `connector-assessment` 与三个响应信封 schema，fixtures `017-connector-assessments`、`018-connector-accounts`、`019-connector-connect`；验收：`validate.mjs` 0 警告、`generate-openapi.mjs --check` 无差异
- [x] `dsh-types::connector`：`ConnectorAccountState/Status/Diagnostic/Assessment`，`connected` 冗余字段与 `expiresAt` 格式化；验收：序列化为 camelCase + `SCREAMING_SNAKE_CASE` 状态
- [x] `dsh-domain::connector`：`ConnectorAccountPort`、`ConnectorTokenGrant`（Debug 脱敏）、`ConnectorTokenCache` 端口、注册表（`[a-z0-9][a-z0-9._-]*` 校验、重复拒绝）、`ConnectorAccountService` 状态机（一次性 state TTL 600s、恒定时间比较、被动刷新、本地优先登出）；验收：单测覆盖过期刷新/state 不匹配/登出清理
- [x] `dsh-case::connector`：7 条评估目录 + 用例出口；验收：`assessments` 顺序与 Java `ConnectorAssessmentCatalog` 一致
- [x] `dsh-infra::connector`：`AesGcmTokenCache`（AES-256-GCM、AAD 绑定 connectorId、密文 Base64URL）与 5 个 Provider（飞书/企业微信/钉钉服务端取号，Notion/Linear OAuth2 授权码）；验收：密文往返、串 id 读取失败、Debug 不含明文
- [x] `dsh-http`：7 条 `/api/harness/connectors/**` 路由，未装配返回 `A0503`，未知 `connectorId` 返回 `A0400`；验收：集成测试覆盖服务端取号与 OAuth 三步流程
- [x] 鉴权：OAuth 回调加入免鉴权白名单（浏览器直达），其余连接器端点仍受 `DSH_API_KEY` 保护；验收：`oauth_callback_is_exempt_from_api_key`
- [x] 降级面收口：`connectors` 从 T2 兜底测试清单移除；`X-DSH-Degraded` 仅覆盖 bots/digital-humans/devices/channels/collaboration
- [x] 配置：`DSH_CONNECTOR_TOKEN_KEY` 与 5 个渠道凭据/端点环境变量；飞书/企业微信/钉钉始终注册，Notion/Linear 仅在有客户端凭据时注册；验收：启动日志 `connectors` 与 `connector_token_key_set`
- [x] 依赖例外登记：`aes-gcm 0.10` + `base64 0.22` 仅进入 `dsh-infra`，已写入 `design.md` §3.8 与 `spec.md` 非目标第 5 条
- [x] 门禁：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-features` 全绿，契约 validate/openapi 无差异
