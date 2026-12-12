# DeepSeek Harness Rust v0.2.3 设计文档：桌面兼容面 + 能力补全

> 配套：`spec.md`（需求与验收 A1–A23）、`tasks.md`（实施顺序 P1–P17）
>
> 一句话：**在不破坏原生契约的前提下，让 rust 服务长出桌面认识的皮，并把审批/鉴权/治理/安全/契约冻结等递延能力一次性补齐。**

## 一、总体架构

```text
dsh-desktop (Tauri 2 + React 19)
  │  REST: {code,info,data}   SSE: meta/chunk/step_break/tool_result/approval/question/done/error
  ▼
┌──────────────────────────────────────────────────────────────────────────┐
│ crates/dsh-http                                                          │
│  /api/harness/**         ──► compat::desktop  (桌面兼容面，新增)         │
│  /api/agent/stream       ──► 分流：桌面体 → sse_profile；原生体 → sse   │
│  /api/agent/{id}/cancel  ──► compat::desktop (新增)                     │
│  /api/harness/approvals/**, /questions/** ──► 审批/人工介入面（新增）   │
│  /api/harness/settings/**, /api/agent/workspaces ──► T1 设置面（新增）  │
│  鉴权中间件（X-API-Key/Bearer）+ 多租户 tenant 提取器（新增）            │
│  CORS 中间件（手写，新增）                                                │
└───────────────┬──────────────────────────────────────────────────────────┘
                ▼
        dsh-case（AgentService / Runner / RunRegistry）
          ├─ ToolHook：0.2.2 静态决策 → 0.2.3 动态审批（挂起/恢复）
          ├─ RunRegistry：增加挂起态、审批单、question 槽
          └─ 租户上下文透传
                ▼
        dsh-domain / dsh-types（契约新增：审批/提问/插件事件，冻结 1.0.0）
                ▼
        dsh-infra（SessionRepository/EventLog 抽象后端；归档/清理；导出）
                ▼
        dsh-plugin-host（多实例/隔离；热重载；签名/权限声明校验）
```

关键约束沿用 0.2.2：`http → case → domain → types` 不新增环；兼容层与新能力只做**翻译/编排**，不重复实现业务；不引入第三方依赖（**唯一例外**：连接器令牌加密引入 `aes-gcm` + `base64`，理由见 §3.8）；`contracts/v1` 既有 schema/字段不可变。

## 二、双契约分流

### 2.1 判定规则

| 入口 | 判定 | 走向 |
| --- | --- | --- |
| `/api/harness/**` | 前缀即兼容面 | 统一 envelope |
| `POST /api/agent/stream` | 请求体含 `message`（字符串）→ 桌面 | 桌面 SSE profile |
| `POST /api/agent/stream` | 请求体含 `content`（数组）→ 原生 | 0.2.2 的 `sse::encode` |
| `POST /api/agent/message` | 原生 | 原样 |
| `POST /api/agent/{agentId}/cancel` | 路径参数版本（桌面） | 兼容处理 |
| `POST /api/agent/cancel` | 既有 | 原样 |

判定放在 handler 内、解析 DTO 之前：用 `serde_json::Value` 探测 `message`/`content` 键，再分别反序列化。同一路由两种 body 都合法，不破坏 0.2.2 契约测试。

### 2.2 为什么不改桌面兼容面

桌面版本节奏与本仓库不同步；`External` 模式已存在，兼容层落地即用，回滚只需停服务；桌面已把「谁是后端」抽象成 HTTP + 端口探测，适配成本集中在 rust 一侧。桌面侧仅需 Managed 拉起逻辑与审批/提问 UI 的消费端变更（见 spec §7）。

## 三、兼容层设计

### 3.1 模块划分（新增）

```text
crates/dsh-http/src/compat/
├── mod.rs        # CompatState、envelope 包装、Degraded 标记、错误码映射
├── desktop.rs    # /api/harness/* 与 /api/agent/{id}/cancel 路由
├── dto.rs        # 桌面 DTO（SessionSummary/ConversationMessage/HarnessPlugin/…）
├── sse_profile.rs# 运行期把 RunEvent 翻译为桌面事件
├── approval.rs   # 审批/提问运行时端点（§五、§六）
└── settings.rs   # T1 设置面（工作区/模型，§三.7）
```

`CompatState` 持有：`Arc<AgentService>`、`Option<Arc<PluginHostService>>`、`agent_runs: Mutex<HashMap<String,String>>`（`agentId→runId`）、`models`、`tenant_extractor`。

### 3.2 Envelope

`{code:"00000","info":"ok","data":<payload>}`。成功 HTTP 200；列表型 `data` 一律数组（空则 `[]`）。错误码映射：

| 内部 | 桌面 code | HTTP | info 示例 |
| --- | --- | --- | --- |
| `InvalidRequest` | `A0400` | 400 | 请求参数不合法：… |
| 鉴权失败 | `A0401` | 401 | 缺少或错误的 API Key |
| `NotFound` | `A0404` | 404 | 会话不存在 |
| `Conflict` | `A0409` | 409 | 该会话正在执行，请先停止 |
| `Timeout` | `A0504` | 504 | 智能体响应超时 |
| `Unavailable` | `A0503` | 503 | 智能体服务不可用 |
| `InvalidResponse`/`Internal` | `A0500` | 500 | 智能体内部错误 |

0.2.2 原生插件管理端点不加信封，保持契约。

### 3.3 SSE profile 映射

桌面白名单：`meta / chunk / reasoning / tool / tool_result / approval / question / plugin_tool_call / finish / done / step_break / error`。新增 `approval`/`question`/`plugin_tool_call`（本版）。映射表：

| `RunEvent` | 桌面 event | payload |
| --- | --- | --- |
| `RunStarted` | `meta` | `{sessionId, runId, agentId}` |
| `AssistantDelta` | `chunk` | `{content, delta, messageId}` |
| `ToolCall{running}` | `step_break` | `{toolName, callId, status, arguments}` |
| `ToolCall{success/failed}` | `step_break` + `tool_result` | `{…,status}` / `{callId,toolName,result,error}` |
| `ApprovalRequired`（新） | `approval` | `{approvalId, runId, toolName, arguments, policy}` |
| `QuestionAsked`（新） | `question` | `{questionId, runId, questions}` |
| `PluginToolCall`（新） | `plugin_tool_call` | `{pluginId, toolName, toolCallId, phase, success}` |
| `AssistantCompleted`/`RunFinished` | `done` | `{sessionId, runId, finishReason, usage}` |
| `Error` | `error` | `{code, message}` |
| 心跳 | `: keepalive` | — |

`sse_profile::encode_desktop` 与 `sse::encode` 并列，由分流选择；预算/keepalive/单终态复用 `SseStream` 外壳。

### 3.4 会话与消息映射

| 桌面字段 | 来源 |
| --- | --- |
| `SessionSummary.agentId` | 会话 id（`agentId=sessionId`） |
| `title` | 首条 user 消息截断 40 字；无则「新会话」 |
| `lastMessage` | 末条消息文本截断 80 字 |
| `updatedAt/createdAt` | 存储时间（RFC3339） |
| `ConversationMessage` | 原生 `ChatMessage` 投影 |

### 3.5 插件页映射

| 桌面调用 | 兼容实现 |
| --- | --- |
| `GET /api/harness/plugins` | `data=[{pluginId,displayName,pluginVersion,runtimeType,status,tools}]`；宿主不可用 `[]` |
| `activate`/`enable` | → `activate` |
| `disable` | → `deactivate` |
| `uninstall` | `A0400` + 提示本版用 deactivate |
| `analyze-jar`/`analyze-maven` | `A0400` + 提示只支持服务端路径安装 |

状态映射：`installed→REGISTERED, active→ACTIVE, inactive→DISABLED, failed→FAILED`。

### 3.6 降级面（T2）

`/api/harness/*` 未命中显式路由时：`GET` → `{"code":"00000","info":"ok","data":[]}` + `X-DSH-Degraded: 1` + WARN 日志；其它方法 → `{"code":"00000","data":null}`。`DSH_COMPAT_STRICT=1` 时改 404。兜底仅限 `/api/harness` 前缀；`/api/agent/*`、`/api/sessions/*` 保持严格 404。

**0.2.3 变更**：连接器（`/api/harness/connectors/**`）已由 §3.8 真实实现并从降级面移出；兜底仍覆盖 bots / digital-humans / devices / collaboration / channels 等其余路径。

### 3.7 T1 设置面

- `/api/agent/workspaces` CRUD：以配置的工作区根为白名单，越界 `A0400`。
- `/api/harness/settings/models*`：渠道 CRUD、激活与上游模型发现。`POST /settings/models` 校验后 upsert，首个启用渠道可自动激活；`POST /settings/models/active` 切换生效渠道；`DELETE /settings/models/{channelCode}` 删除后晋升首个启用渠道；`POST /settings/models/discover` 代理 openai / anthropic / ollama 的模型列表。配置原子落盘 `DSH_MODELS_FILE`（默认与数据库同目录 `models.json`，Unix 0600），激活后下一步即生效；`GET /runtime/models` 仅返回启用且 `modelCode` 非空的渠道，不含 key/baseUrl。

### 3.8 连接器账号面（对齐 dsh-java 0.2.3 `plugins/dsh-connector-providers`）

桌面「设置 → 扩展 → 连接器」在 0.2.3 由 Java 插件提供；Rust sidecar 本版补齐等价实现，语义逐条对齐：

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/harness/connectors/assessments` | 评估目录（静态 7 条，feishu/wecom/dingtalk/notion/linear/tencent-docs/tencent-meeting，顺序与 Java 一致） |
| GET | `/api/harness/connectors/accounts` | 已注册 Provider 的账号状态（按 `connectorId` 升序，读取时被动刷新） |
| GET | `/api/harness/connectors/accounts/{connectorId}` | 单连接器状态；未注册 → `A0400` |
| POST | `/api/harness/connectors/accounts/{connectorId}/connect` | 发起连接/再次授权 |
| GET | `/api/harness/connectors/accounts/{connectorId}/oauth/callback` | OAuth 回调（**免鉴权**） |
| POST | `/api/harness/connectors/accounts/{connectorId}/disconnect` | 断开并清空本地密文缓存 |
| POST | `/api/harness/connectors/accounts/{connectorId}/refresh` | 显式刷新 |

**分层落点**

| 层 | 文件 | 职责 |
| --- | --- | --- |
| 契约 | `contracts/v1/http/desktop/connector-*.schema.json` + `fixtures/http/desktop/017..019` | 状态/诊断/评估 schema，信封复用 |
| types | `dsh-types::connector` | `ConnectorAccountState/Status/Diagnostic/Assessment`（不含令牌字段） |
| domain | `dsh-domain::connector` | `ConnectorAccountPort`、`ConnectorTokenGrant`（Debug 脱敏）、`ConnectorTokenCache`、注册表、`ConnectorAccountService` 状态机 |
| case | `dsh-case::connector` | 评估目录 + 用例出口；未知 id → `A0400` |
| infra | `dsh-infra::connector::{cache,feishu,wecom,dingtalk,notion,linear}` | AES-GCM 令牌缓存与 5 个渠道适配器 |
| http | `dsh-http::compat::connector` + `routes::CONNECTOR_*` | 协议转换；未装配 → `A0503` |

**状态机**（`ConnectorAccountService`）

1. `connect`：端口返回 `Authorized` → 写密文缓存并置 `CONNECTED`；返回 `AuthorizationRequired` → 记录一次性 state（TTL 600s）并置 `AUTHORIZATION_REQUIRED`；端口错误 → `ERROR` + 分类诊断。
2. `complete_authorization`：校验 `code` 非空、state 存在、未过期、恒定时间比较；失败返回 `AUTHORIZATION_NOT_STARTED / _EXPIRED / _STATE_MISMATCH`，**不写入令牌**。
3. `status`：`CONNECTED` 且授予过期、或 `EXPIRED` 且有授予 → 被动刷新；有状态却无授予 → `TOKEN_NOT_FOUND`，绝不伪报已连接。
4. `disconnect`：本地优先——远端吊销失败也清理密文缓存，诊断置 `DISCONNECT_FAILED`。
5. 所有第三方错误折叠为 `ConnectorDiagnostic{code,message,retryable}`，不透传原始响应体；5xx/429 可重试，4xx 明确拒绝。

**令牌与会话密钥**

- `AesGcmTokenCache`：AES-256-GCM，密文 `Base64URL(nonce||ciphertext)` 存进程内 Map，AAD 绑定 `connectorId`（串 id 读取必然失败）；明文仅在加解密瞬间存在于栈上。
- 密钥来源 `DSH_CONNECTOR_TOKEN_KEY`（Base64 32 字节）；缺省生成随机会话密钥，进程重启即失效（不落盘）。

**凭据与端点环境变量**

| 连接器 | 必填 | 端点覆盖 |
| --- | --- | --- |
| 飞书 | `DSH_FEISHU_APP_ID` / `DSH_FEISHU_APP_SECRET` | `DSH_FEISHU_TOKEN_ENDPOINT` |
| 企业微信 | `DSH_WECOM_CORP_ID` / `DSH_WECOM_CORP_SECRET` | `DSH_WECOM_TOKEN_ENDPOINT` |
| 钉钉 | `DSH_DINGTALK_APP_KEY` / `DSH_DINGTALK_APP_SECRET` | `DSH_DINGTALK_TOKEN_ENDPOINT` |
| Notion | `DSH_NOTION_CLIENT_ID` / `DSH_NOTION_CLIENT_SECRET` | `DSH_NOTION_{AUTHORIZE,TOKEN,REVOKE}_ENDPOINT`、`DSH_NOTION_REDIRECT_URI` |
| Linear | `DSH_LINEAR_CLIENT_ID` / `DSH_LINEAR_CLIENT_SECRET` | `DSH_LINEAR_{AUTHORIZE,TOKEN}_ENDPOINT`、`DSH_LINEAR_REDIRECT_URI`、`DSH_LINEAR_SCOPE` |

- 飞书/企业微信/钉钉**始终注册**（缺凭据 → `*_CREDENTIALS_REQUIRED` 诊断）；Notion/Linear 仅在配置客户端凭据时注册（与 Java 一致）。
- 默认回调地址为 `http://localhost:8090/api/harness/connectors/accounts/{id}/oauth/callback`（Rust sidecar 默认端口），可用 `*_REDIRECT_URI` 覆盖；端口变化时必须同步覆盖。

**依赖例外**：`aes-gcm 0.10` + `base64 0.22`。理由是 AEAD 不能用标准库手写实现（手写 AEAD 等于自造密码学），且 `aes-gcm` 为 RustCrypto 维护的主流实现；`base64` 用于密钥/密文/state 编码。二者仅进入 `dsh-infra`，`dsh-domain`/`dsh-http` 不感知。

**测试**：`crates/dsh-case/tests/connector_accounts.rs`（过期被动刷新、state 不匹配、登出清理、密文往返与 Debug 脱敏、注册约束）、`crates/dsh-http/tests/connectors.rs`（7 条评估、服务端取号连接/刷新/断开、OAuth 回调三步、未知 id、未装配 `A0503`、回调免鉴权）。

## 四、鉴权、CORS 与多租户

### 4.1 鉴权（完整体系，本版交付）

- `DSH_API_KEY`：配置后启用校验。支持 `X-API-Key` 与 `Authorization: Bearer`。
- 多 key：`DSH_API_KEY` 支持逗号分隔多值；管理端点 `GET/POST/DELETE /api/harness/settings/api-keys`（需 `DSH_PLUGIN_ADMIN_TOKEN` 或回环）增删 key。key 不落日志、不落普通存储（仅内存/受限文件）。
- 免鉴权白名单：`GET /health`、`GET /api/harness/config/effective`、`GET /api/harness/connectors/accounts/{id}/oauth/callback`（回调由浏览器直接打开，安全性由一次性 `code` + 10 分钟内有效的 `state` 保证）。
- 未配置时不校验（与 0.2.2 一致，External 开箱即用）。
- 与 `DSH_PLUGIN_ADMIN_TOKEN` 职责分离：前者管 API 访问，后者管插件管理端点。

**实现备注（P9，已落地）**

- `AuthConfig`（`crates/dsh-http/src/auth.rs`）内部为 `Arc<RwLock<HashMap<key, KeyEntry>>>`，运行期可增删；`DSH_API_KEY` 与 `DSH_API_KEYS` 均按逗号拆分并支持 `key[:tenant]`。
- `DSH_API_KEYS_FILE`（可选）：每行 `key[:tenant]`，忽略空行与 `#` 注释；启动时载入并与环境变量合并（环境变量优先）。运行期新增的 key 与文件来源的 key 会回写该文件（Unix 下权限 0600），环境变量注入的 key **不落盘**。
- 管理端点返回 `ApiKeyInfo { id, hint, tenant, source, createdAt }`：`hint` 仅保留首尾 4 字符，`id` 为不可逆指纹，用于 DELETE；响应永不回显原始 key。
- 管理端点鉴权复用 `DSH_PLUGIN_ADMIN_TOKEN`（`x-plugin-admin-token`）或回环；与业务 API Key 完全分离，避免两套凭证语义混淆。
- 白名单按方法判定：仅 `GET /health`、`GET /api/harness/config/effective` 与 `GET .../connectors/accounts/{id}/oauth/callback` 豁免，其它方法（含 POST /health）仍需 key。

### 4.2 多租户隔离（本版交付）

- `tenant_id` 来源：`X-Tenant-Id` 头（External 多租户场景）或桌面在 spawn 时注入（Managed 单租户固定值）。缺失时归默认租户 `default`。
- 隔离粒度：会话/事件/插件配置按 `tenant_id` 行级过滤；所有 Repository 查询强制带 `tenant_id` 条件。
- 实现：在 `dsh-case` 的服务入口注入 `TenantContext`，Repository trait 方法签名增加 `tenant_id` 参数（0.2.2 的无租户调用传 `default`，保持兼容）。
- 安全：跨租户访问一律 `A0404`（不泄露存在性）；集成测试断言跨租户不可见。

**实现备注（P10，已落地）**

- 租户提取优先级：API Key 映射（启用鉴权）→ `X-Tenant-Id`（未启用鉴权）→ `DSH_DEFAULT_TENANT`（默认 `default`）。鉴权启用时不再信任 `X-Tenant-Id`，避免越权切换租户。
- `SessionRepository` 方法签名改为 `load(id, tenant)` / `list(tenant, limit)` / `owner(id)`（后者用于跨租户存在性判定）；历史 `NULL` 租户行统一用 `COALESCE(tenant,'default')` 归默认租户。
- `EventLog` 的 `append/append_many/list_after/last_seq` 全部增加 `tenant` 参数；迁移 `0003-event-tenant` 为 `session_event` 增加租户列，并把唯一约束改为 `(session_id, tenant, seq)`，使同会话 ID 在不同租户下序号独立。
- 指定 `sessionId` 但归属其它租户时，运行入口在新建前查询 `owner` 并返回 `not_found`，避免覆盖写。
- 取消路径对在途会话（尚未落库）不强制租户校验，已落库会话按 `owner` 校验；跨租户取消返回 `not_found`。

### 4.3 CORS

手写中间件（不引 tower-http）：对带 `Origin` 的请求回显 `Access-Control-Allow-Origin`、`Vary: Origin`，允许 `Content-Type, X-API-Key, Authorization, X-Tenant-Id, Last-Event-ID`；`OPTIONS` 直接 204。允许 origin 由 `DSH_CORS_ORIGINS` 配置，默认 `tauri://localhost,http://tauri.localhost,http://localhost:1420`。SSE 补充 `X-Accel-Buffering: no`。

## 五、审批与权限矩阵

### 5.1 类型与匹配规则（`dsh-types::policy`）

策略纯数据 + 匹配逻辑，`dsh-types` 定义、`dsh-case`/`dsh-http`/`dsh-runtime` 共用：

```text
PolicyAction      = allow | deny | approve
TimeoutAction     = allow | deny（默认 deny）
PolicyCondition   = { path, equals?, prefix? }        # path 支持 "path"/"args.path"
PolicyRule        = { tool, action, arguments[]?, reason? }
ToolPolicy        = { rules: PolicyRule[], default: PolicyAction = allow }
PolicyDecision    = Allow | Deny{reason} | Approve{reason}
ApprovalStatus    = pending | approved | rejected
ApprovalDecision  = Approve{arguments?} | Reject{reason}
ApprovalTicket    = { id, run_id, session_id, tenant_id, tool_name, arguments,
                      policy, created_at, status, resolved_at? }
```

- `ToolPolicy::evaluate(tool, arguments)`：规则按声明顺序**首个匹配生效**；`tool` 支持 `*` 通配（手写 glob，不引第三方依赖）；`arguments` 条件全部满足才算命中；未命中走 `default`。
- `default` 缺省 `allow`：未配置策略时行为与 0.2.2 完全一致。
- `ApprovalDecision::Approve` 可携带修改后的 `arguments`，用于「批准并改参数」。
- 0.2.2 的 Hook 静态 `deny` 继续作为独立的、优先级更高的短路层保留，不并入策略规则。

### 5.2 运行期策略（`dsh-case::ToolPolicyRuntime`）

`ToolPolicyRuntime { policy: RwLock<ToolPolicy>, approval_timeout: Duration, on_timeout: TimeoutAction }`：

- `evaluate(tool, args)` 转调 `ToolPolicy::evaluate`；
- `snapshot()` / `replace(policy)` 供 `/api/harness/settings/policies` 读写；
- `approval_timeout()` / `on_timeout()` 供 runner 使用。

`AgentService` 通过 `with_tool_policy(Arc<ToolPolicyRuntime>)` 注入；未注入时不做策略判定。

### 5.3 挂起/恢复（`RunRegistry`）

`RunRegistry` 新增两块状态：

- `suspended: HashMap<RunId, Suspension>`，`Suspension { approval_id, sender: oneshot::Sender<ApprovalDecision> }`；
- `approvals: HashMap<String, ApprovalTicket>`。

对外方法：

| 方法 | 语义 |
| --- | --- |
| `suspend(run_id, ticket) -> oneshot::Receiver<ApprovalDecision>` | 登记审批单与挂起槽 |
| `resolve_approval(id, decision)` | 未知 `NotFound`、已决 `Conflict`；更新 `status/resolved_at`、移除挂起槽并唤醒 run |
| `pending_approvals(tenant)` | 仅 `pending`，按创建时间升序，租户过滤 |
| `deny_all_suspended(reason)` | 关闭时把所有在途挂起按 `Reject` 处理 |
| `RunRegistration::drop` | 清理该 run 的挂起槽与待决审批单，避免超时/取消后残留 |

审批单 id 采用 `apv-<millis>-<counter>`（模式同 `new_run_id`）。

### 5.4 Runner 判定链

工具调用前依次经过：

1. **PRE Hook**（0.2.2）：`block`/`deny` 直接以 `conflict` 短路，工具不执行、不调 POST；
2. **策略**：`deny` → `conflict`；`approve` → 生成审批单、`runs.suspend`、`sink.emit(RunEvent::ApprovalRequired)`，随后 `tokio::select!` 同时等待审批结果、取消信号与 `approval_timeout`：
   - 批准 → 用（可能被修改的）参数继续执行；
   - 拒绝 → 该工具以 `conflict` 失败，run 继续后续模型步；
   - 取消 → run 以 `FinishReason::Cancelled` 收尾；
   - 超时 → 先 `resolve_approval(Reject{timed out})` 清理，再按 `on_timeout`（默认 deny）处理；
3. **执行体**（`call_async` 优先，回退 `spawn_blocking`）；
4. **POST Hook**（仅通知）。

runner 内部用 `ToolOutcome { Done(Result<JsonValue, Error>), Cancelled }` 区分「工具失败」与「运行取消」，避免取消被误记为工具错误。

### 5.5 事件与 HTTP

- 新事件 `RunEvent::ApprovalRequired { approval_id, run_id, tool_name, arguments, policy }`。
- 原生 `sse::encode` 跳过该事件（与 `Started` 一致），0.2.2 事件序列不变。
- 桌面 `sse_profile` 映射为 `approval`，载荷 `{approvalId, runId, toolName, arguments, policy}`。
- 端点：
  - `GET /api/harness/approvals/runtime/pending` → 统一信封 + `RuntimeApproval[]`（替换现有空数组实现）。
  - `POST /api/harness/approvals/runtime/{approvalId}/resolve`（**桌面实际调用路径，优先兼容**）：body `{ verdict, arguments?, reason? }`，`verdict` 支持 `ALLOW_ONCE|ALLOW_SESSION|DENY|CANCEL`；`CANCEL` = 拒绝审批并取消 run。
  - `POST /api/harness/approvals/{id}/approve|reject`（设计文档路径）：与 `resolve` 共用决策逻辑，`approve` 可带修改后的参数。
  - `GET/PUT /api/harness/settings/policies`：读取/替换内存策略；需 `DSH_PLUGIN_ADMIN_TOKEN` 或回环访问。
- 错误映射沿用兼容层：未知审批单 `A0404`、重复决策 `A0409`、未知 verdict `A0400`、策略运行时缺失 `A0503`。

### 5.6 配置与关闭

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `DSH_TOOL_POLICY` | 未配置 | 策略 JSON 文件路径；读取/解析失败启动即失败（非零退出 + 中文 stderr） |
| `DSH_APPROVAL_TIMEOUT_S` | `300` | 审批等待秒数，`0` 视为非法 |
| `DSH_APPROVAL_ON_TIMEOUT` | `deny` | 超时动作：`allow` / `deny` |

- 服务启动日志增加 `tool_policy_rules` 与 `approval_timeout_s`。
- 关闭流程在插件退停与 run 排空之前调用 `runs().deny_all_suspended("service shutting down")`，保证在途挂起不卡死。

### 5.7 契约与测试

- 新增 schema：`v1/http/desktop/approval.schema.json`、`approvals.response.schema.json`、`v1/policy/tool-policy.schema.json`；
- 新增 fixture：`fixtures/http/desktop/005-approvals`、`006-policies`，登记 `fixtures/index.json`；
- 单测：`dsh-types` 覆盖通配/参数条件/默认放行；`dsh-case` 覆盖 allow/deny/approve（批准、拒绝、超时、取消）与 `RunRegistry` 挂起槽；`dsh-http` 集成测试覆盖「命中策略 → SSE `approval` → GET pending → resolve → `done`」；
- 契约门禁：`validate.mjs` 0 error/0 warning、`generate-openapi.mjs --check` 无差异。

> **实现状态（P7 已完成）**：`dsh-types::policy`、`dsh-case::{policy,run_registry,runner}`、`dsh-http::compat::approval`、`apps/dsh-runtime/{config,main}.rs` 已落地；新增单测 7 个（runner 策略/审批路径）、集成测试 3 个（审批流/未知单/未知 verdict），全量门禁绿。

### 5.8 与 0.2.2 Hook 的关系

0.2.2 `PluginHook` 的 `PRE` 静态决策（allow/deny/超时 fail-open）保持不变；本版在其后插入审批判定层：静态 deny 短路 → 否则查策略 → `approve` 则挂起。`POST` hook 不变。

## 六、人工介入（提问）

### 6.1 触发方式（以桌面实际实现为准）

桌面端已把人工提问实现为内置工具 `ask_user_question`（`QuestionCard` 注释与 `ConversationView` 均按该工具名判断）。因此本版不新增模型私有协议：模型调用工具 `ask_user_question`，runner 在**工具查找与执行之前**拦截，挂起 run，发出 `QuestionAsked`，等待回答/跳过。`dsh-infra` 注册一个仅声明 descriptor 的 `AskUserQuestionTool`，让模型能在工具目录中看到它；其 `call` 永远不应被直接执行。

### 6.2 类型与事件

`dsh-types::question`：

```text
QuestionOption   = { label, description? }
QuestionItem     = { id, question, header?, options?: QuestionOption[], multiSelect }
QuestionStatus   = pending | answered | skipped
QuestionTicket   = { id, run_id, session_id?, tenant_id, questions, created_at,
                     status, resolved_at? }
QuestionAnswer   = { id, selected: string[], custom? }
QuestionDecision = Answer(QuestionAnswer[]) | Skip{reason}
```

数据形状对齐桌面 `RuntimeQuestion`：问题项是数组 `questions[]`（设计早期草案的单问题形态不再使用）。事件：

```text
RunEvent::QuestionAsked { question_id, run_id, questions }
```

原生 `sse::encode` 跳过该事件（与 `Started`/`ApprovalRequired` 一致）；桌面 `sse_profile` 映射为 `question`，载荷 `{questionId, runId, questions}`。

### 6.3 挂起/恢复（与审批共用）

`RunRegistry` 的 `suspended` 从“单一审批槽”改为枚举槽：

```text
Suspension = Approval { approval_id, sender: oneshot<ApprovalDecision> }
           | Question { question_id, sender: oneshot<QuestionDecision> }
```

一个 run 同一时刻只有一个挂起（审批或提问），通过枚举区分，避免两套等待状态互相覆盖。新增 `questions` 表（容量 1024，保留已决记录用于重复决策判定）与方法：

| 方法 | 语义 |
| --- | --- |
| `suspend_question(run_id, ticket) -> Receiver<QuestionDecision>` | 登记问题单与挂起槽 |
| `resolve_question(id, decision)` | 未知 `NotFound`、已决 `Conflict`；更新状态/时间并唤醒 run |
| `pending_questions(tenant)` | 仅 `pending`，按创建时间升序，租户过滤 |
| `skip_all_questions(reason)` | 关闭时把在途提问按跳过处理 |

`RunRegistration::drop` 按枚举清理对应挂起槽与仍待决的单据；`deny_all_suspended` 只处理审批分支，不再误伤提问。问题单 id 采用 `qst-<millis>-<counter>`。

### 6.4 Runner 判定与超时

runner 在重复调用检查后、工具查找前增加分支：`call.name == ask_user_question` 时调用 `ask_user_question(...)`：

1. 解析参数 `{questions:[{id?,question,header?,options?,multiSelect?}]}`（兼容单问题 `question`；缺 `id` 生成 `q1..`；空则补兜底问题）。
2. 生成 `QuestionTicket` → `runs.suspend_question` → `sink.emit(QuestionAsked)`。
3. `tokio::select!` 同时等待回答、`signal.changed()` 与超时（复用 `ToolPolicyRuntime::approval_timeout()`，默认 300s）：
   - 回答 → 工具结果 `{"submitted":true,"answers":[...]}`，run 继续；
   - 跳过 → 工具结果 `{"submitted":false,"skipped":true,"reason":...}`，run 继续；
   - 取消 → 先按跳过清理挂起单，再以 `FinishReason::Cancelled` 收尾；
   - 超时 → 先 `resolve_question(Skip{question timed out})` 清理，再返回跳过结果，不阻塞运行。

跳过与超时都作为**工具成功结果**返回，避免模型把“用户未回答”误判为工具故障。

### 6.5 HTTP 端点

- `GET /api/harness/questions/runtime/pending` → 统一信封 + `RuntimeQuestion[]`。
- `POST /api/harness/questions/runtime/{questionId}/answer`（**桌面实际路径，优先兼容**）：body `{answers:[{id,selected,custom?}]}` → `{submitted:true}`。
- `POST /api/harness/questions/{questionId}/answer`（设计文档路径）：与桌面路径共用决策逻辑。
- `POST /api/harness/questions/{questionId}/skip`（设计文档路径）：按跳过解决。
- 未知问题单 `A0404`，重复回答/跳过 `A0409`。

### 6.6 关闭与事件映射

关闭流程在审批 `deny_all_suspended` 之后调用 `skip_all_questions`，保证提问中的 run 不卡死。桌面 SSE 映射见 §3.3：`QuestionAsked → question`。


## 七、事件治理与会话导出/审计

### 7.1 事件归档/清理

- 策略配置：`DSH_EVENT_RETENTION_DAYS`（保留天数）、`DSH_EVENT_ARCHIVE_BEFORE_CLEAN`（清理前是否归档）、归档目标路径 `DSH_EVENT_ARCHIVE_DIR`。
- 后台任务（tokio interval）：扫描超过保留期的 `session_event`，归档则写入 `<archive_dir>/<tenant>/<date>.jsonl` 后删除原行；不归档则直接删除。
- 归档不影响在途 run（只处理已结束 run 的事件）；归档文件可读回用于审计。

**实现备注（P11，已落地）**

- `EventMaintenance` trait 由 SQLite 与内存后端实现；SQLite 用 `NOT EXISTS(active_run_id IS NOT NULL)` 双重校验（扫描时 + 删除前），避免在途 run 事件被删。
- 归档文件按 `<archive_dir>/<tenant>/<YYYY-MM-DD>.jsonl` 追加写；归档失败直接返回错误且**不删除**，后台任务只告警并等待下一轮重试。
- 后台任务使用 `spawn_blocking` 隔离文件与数据库 IO，`interval` 每小时执行一次；`DSH_EVENT_RETENTION_DAYS=0` 关闭。
- `DSH_EVENT_ARCHIVE_BEFORE_CLEAN=false` 时只删不归档；非法布尔值启动失败。
- 清理失败不阻断服务（告警 + 下次重试）。

### 7.2 会话导出/审计

- `GET /api/sessions/{id}/export?format=jsonl`：导出该会话全部事件为 JSONL（流式下载）。
- 审计视图：`GET /api/audit/sessions`（只读分页，按时间/租户过滤），字段同 `SessionSummary` + `event_count`。
- 导出/审计均受鉴权与租户隔离约束。

**实现备注（P11，已落地）**

- 导出复用 `AgentService::session_events`（跨租户 → 404），支持 `format=jsonl|text`，`limit` 默认 10000、上限 100000；响应带 `Content-Disposition` 附件名。
- 审计 `GET /api/audit/sessions` 返回 `{items,total,limit,offset}`；`limit` 默认 50、上限 500；`items` 含 `sessionId/agentId/title/messageCount/eventCount/activeRunId/tenant/createdAt/updatedAt`。
- 范围过滤基于 `updated_at` 的 `from/to`（RFC3339 含端点），时间列文本可直接比较。

## 八、可插拔存储后端

- 抽象：`dsh-domain` 已有的 `SessionRepository`/`EventLog` trait 即后端接口；本版把实现选择从 `dsh-runtime` 的硬编码改为**注册表模式**：`StorageBackend` trait（`open(config) -> (SessionRepository, EventLog)`），`DSH_STORE` 选择实现（`sqlite`/`memory` 内置），预留扩展点。
- 不新增第三方存储后端实现；仅把切换路径打通，并确保 `memory` 与 `sqlite` 功能等价（集成测试同用例跑两种后端）。
- 多租户 `tenant_id` 过滤在 trait 方法签名层统一，各后端实现都必须遵守。

**实现备注（P12，已落地）**

- `StorageBackend` 定义在 `crates/dsh-infra/src/store/backend.rs`：`name()` + `open() -> StorageParts { sessions, events, maintenance }`；`SqliteBackend` 在构造时接收路径，避免把配置类型下推到 `dsh-domain`。
- `StorageRegistry` 维护 `name → Arc<dyn StorageBackend>`，`dsh-runtime` 注册内置后端后按 `DSH_STORE` 打开；未知名称在配置阶段即报错并列出可选值。
- 扩展点：新增后端实现 `StorageBackend` 并 `register` 即可，HTTP/case 层不感知具体实现；`dsh-domain` 仍只依赖端口 trait。
- 参数化测试 `memory_backend_is_equivalent` / `sqlite_backend_is_equivalent` 对两种后端执行同一组读写断言。

## 九、插件安全

### 9.1 签名校验

- 插件清单（manifest）支持可选 `signature` 字段；加载时用配置的公钥（`DSH_PLUGIN_VERIFY_KEYS`，逗号分隔）验签。
- 配置 `DSH_PLUGIN_REQUIRE_SIGNATURE=1` 时，无签名或验签失败的插件拒绝加载并记 `failed`。
- 仅校验清单声明的内容哈希，不做 JVM 字节码级校验（边界声明同 0.2.2）。

**实现备注（P13，已落地）**

- 受「不新增第三方依赖」约束，0.2.3 的验签算法为 **HMAC-SHA256**（标准库手写实现），`DSH_PLUGIN_VERIFY_KEYS` 为共享验证密钥（逗号分隔，任一匹配即通过）；签名覆盖「去除 `signature` 字段后的紧凑 JSON」。接口保持不变，后续可在不改变清单格式的前提下替换为非对称算法（Ed25519）。
- 清单查找：目录插件读 `<dir>/plugin.json` 或 `<dir>/manifest.json`；文件插件读 `<file>.manifest.json` 或同目录 `plugin.json`。
- `DSH_PLUGIN_REQUIRE_SIGNATURE=1` 必须同时配置 `DSH_PLUGIN_VERIFY_KEYS`，否则启动失败；验签失败记 `failed` 且不触达宿主。

### 9.2 运行沙箱与权限声明（实现备注）

- 受分层约束，插件宿主不依赖 `dsh-infra`；路径沙箱在 `dsh-plugin-host::security` 内实现等价的前缀白名单（词法规范化 + `starts_with`），与 `ReadFileSandbox` 语义一致。
- `DSH_PLUGIN_ENFORCE_PERMISSIONS=1` 时：工具名不在 `permissions.tools` 内不注册；调用参数中含 `path`/`file`/`dir`/`cwd`/`root` 等字段的字符串按 `permissions.paths` 前缀校验，越权返回 `InvalidRequest` 并记录 `audit=true` 日志。
- 默认关闭强制模式以保持 0.2.2 兼容；缺失清单时取最小权限（tools/paths 均为空）。
- 审计：拒绝加载、签名失败、工具/路径越权均输出 `target=dsh_plugin_host, audit=true` 的结构化日志，可直接采集。

## 十、宿主多实例与热重载

### 10.1 多实例/隔离

- `PluginHostSupervisor` 从单实例升级为**实例池**：可配置 `DSH_PLUGIN_HOST_INSTANCES`（默认 1）；按插件路由到指定实例，实现插件间隔离。
- 容器隔离：预留 `container_mode`（`none`/`process`），本版交付 `process`（每实例独立子进程），容器运行时（docker 等）留接口不实现。
- 实例故障：单实例崩溃按 0.2.2 退避重启，不影响其它实例上的在途调用。

### 10.2 热重载细粒度

- 支持单插件 `reload`：`POST /api/harness/plugins/{id}/reload` → 停用 → 重新加载清单 → 激活，不重启宿主、不影响其它插件的在途调用。
- 重载期间该插件的新调用排队或返回 `Unavailable`（可配），在途调用等待完成（带超时）。

**实现备注（P14，已落地）**

- 实例池内置于 `PluginHostService`：`instances: Vec<HostInstance>`，每个实例持有独立客户端、信号量与通知消费任务；`DSH_PLUGIN_HOST_INSTANCES` 控制数量，`PluginHostService::start` 按配置拉起 N 个子进程。
- 路由：`instance_of(plugin_id)` 用稳定哈希取模；`PluginMeta` 记录 `instance`，安装/激活/停用/工具刷新均路由到归属实例。共享 `ToolRegistry` 与 `PromptSet`，工具名前缀含插件 ID，天然避免跨实例冲突。
- 对账：逐实例查询 `plugin.status`；已归属其它实例的插件不会被当前实例接管，保证重启后路由稳定；单个实例查询失败只告警，不影响其它实例。
- 崩溃重启：`is_alive` 要求全部存活；`reconnect_with` 只重建已退出实例并单独重启其通知消费，其余实例在途调用不受影响；退避策略沿用 0.2.2 监督器。
- 热重载：`reload` 先停用 → 重新读取清单/验签/权限 → 激活；工具在停用阶段注销，新调用返回工具不可用，在途调用持有原工具句柄继续执行（受 `tool_timeout` 约束）。
- 隔离模式：`DSH_PLUGIN_CONTAINER_MODE=none|process`（默认 `process`，每实例独立子进程）；`docker` 等未实现值启动即报错，接口保留。

## 十一、插件事件流扩展

- 0.2.2 插件事件只记日志；本版把插件生命周期（installed/activated/deactivated/failed）与调用（start/result）作为**新事件类型**写入 `session_event` 并扩展 SSE。
- 新增事件走**新事件名**（如 `plugin_lifecycle`、`plugin_tool_call`），原生 12 类事件与 4 类 SSE 事件不变；原生客户端按白名单忽略未知事件，兼容。
- 契约升版：新事件类型纳入 `contracts/v1` 并录制 fixture，作为冻结 1.0.0 的一部分。

**实现备注（P15，已落地）**

- `dsh-types` 新增 `event_type::PLUGIN_LIFECYCLE` / `PLUGIN_TOOL_CALL`，`ALL` 扩展为 14 项；`session_event.schema.json` 的开放 `type`/`payload` 不变，新增 `plugin-lifecycle.payload.schema.json` 与 `plugin-tool-call.payload.schema.json` 约束载荷。
- `dsh-domain` 新增 `PluginEventPhase { Start, Result }` 与 `RunEvent::PluginToolCall { plugin_id, tool_name, tool_call_id, phase, success }`。
- `dsh-case`：插件工具（`plugin__<pluginId>__<tool>`）调用前后发射 `PluginToolCall`，并以 `plugin_tool_call` 写入当前业务会话事件流（`phase=start|result`，result 带 `success`）；`record_plugin_event` 把生命周期（installed/activated/deactivated/reloaded/failed）写入保留会话 `plugin-lifecycle`，不创建会话行。
- `dsh-http`：原生 `sse::encode` 跳过新事件，0.2.2 的 4 类 SSE 序列不变；桌面 `sse_profile` 映射为 `plugin_tool_call`。插件安装/启用/停用/重载端点写 `plugin_lifecycle`。
- 契约：新增 `fixtures/persistence/003-plugin-events`（业务会话调用 + 生命周期），`validate.mjs` 支持 `meta.contracts.payloads` 按事件类型校验载荷；`contract_replay.rs` 新增插件事件回放。

## 十二、契约冻结 1.0.0

- 本版所有新增契约（桌面兼容 schema、审批/提问 schema、插件事件扩展）全部录入 `contracts/v1`，补 fixtures，通过 `validate.mjs` 与 `contract_replay.rs`。
- 录制通过后 `CONTRACT_VERSION` 从 `1.0.0-draft.1` 升为 `1.0.0`；`/health`、`/api/harness/config/effective` 同步返回。
- 升版为**收口动作**（P16）：在 P1–P15 全部完成并门禁绿后执行；升版前不发版。
- 既有 schema/字段保持不变，只新增；原生端点双轨并存，保证 0.2.1/0.2.2 客户端不破坏。

**实现备注（P16，已落地）**

- `CONTRACT_VERSION`、`contracts/VERSION`、`fixtures/index.json`、OpenAPI `info.version` 统一为 `1.0.0`；`/health`、`config/effective` 与 ready 行由同一常量输出。
- 补齐 P9–P15 端点契约：`v1/http/desktop/api-key(.response|s).schema.json`、`v1/http/api-key-add.request.schema.json`、`api-key-remove.request.schema.json`、`v1/http/audit-sessions.response.schema.json`、`v1/http/desktop/harness-plugin.response.schema.json`。
- 新增 fixtures：`http/desktop/009-api-keys`、`010-api-key-add`、`011-api-key-remove`、`012-audit-sessions`、`http/plugins/002-reload`、`persistence/003-plugin-events`；`contract_replay.rs` 覆盖插件事件回放。
- OpenAPI 路由表补齐 `GET /api/sessions/{sessionId}/export`、`GET /api/audit/sessions`、`GET/POST/DELETE /api/harness/settings/api-keys`、`POST /api/harness/plugins/{pluginId}/reload`。

## 十三、部署与启动

### 13.1 External

```bash
DSH_BIND_ADDR=127.0.0.1:8090 \
DSH_STORE=sqlite DSH_DB_PATH=~/dsh/data.db \
DSH_MODEL=deepseek DEEPSEEK_API_KEY=... \
DSH_API_KEY=... \
dsh-runtime
```

先 rust 后桌面；未设 `DSH_AGENT_URL` 时桌面探测 8090 可达即复用，否则走 Managed（13.2）。External 用户建议显式设 `DSH_AGENT_URL` 避免误判。

### 13.2 Managed sidecar 接口契约（已实现，P6）

- 二进制名 `dsh-runtime`（Windows `.exe`）。
- `--version` → stdout `dsh-runtime <version>` 立即退出 0；`--help` → 用法退出 0；未知参数 → stderr 中文 + 退出 2。
- `--bind <host:port>` / `--api-key <token>` / `--data-dir <dir>` 覆盖环境变量（经 `EnvOverrides`，不用 `set_var`）。
- 绑定成功后 stdout 写单行 `{"event":"ready","host","port","pid","version","contract"}` 并 flush（tracing 强制 stderr，保证为首行）。
- 捕获 SIGINT/SIGTERM 优雅退出：停监督器 → 宿主优雅(5s) → 排空 run(5s) → 退出 0；配置/绑定错误退出 1。
- 桌面侧先 SIGTERM、等 ≤10s、再 SIGKILL 兜底。

## 十四、实施顺序与里程碑

| 阶段 | 内容 | 出口 | 状态 |
| --- | --- | --- | --- |
| P1 | 契约：桌面 schema + openapi + fixtures | `validate.mjs`/`--check` 绿 | 已完成 |
| P2 | 兼容层骨架：信封、错误码、CORS、`config/effective`、鉴权中间件 | 桌面 `readHealth` 通过 | 已完成 |
| P3 | 会话面：sessions/messages 映射（只读）+ 租户隔离基础 | A2/A5 通过 | 已完成 |
| P4 | 对话面：桌面 stream profile + 取消 + `done.sessionId` | A3/A4 通过 | 已完成 |
| P5 | 插件页 + T1/T2 降级面 + API Key | A6/A7/A8 通过 | 已完成 |
| **P6** | **Sidecar 托管契约（CLI/ready/SIGTERM/退出码/smoke）** | A10/A11/A12 通过 | **已完成** |
| P7 | 审批与权限矩阵：策略、审批单、挂起/恢复 | A13 通过 | 已完成 |
| P8 | 人工介入：question 事件、回答端点 | A14 通过 | 已完成 |
| P9 | 完整鉴权：多 key 管理、Bearer、白名单 | A15 通过 | 已完成 |
| P10 | 多租户：tenant 提取、行级隔离 | A16 通过 | 已完成 |
| P11 | 事件归档/清理 + 会话导出/审计 | A17/A18 通过 | 已完成 |
| P12 | 可插拔存储后端 | A19 通过 | 已完成 |
| P13 | 插件安全：签名校验、沙箱、权限声明 | A20 通过 | 已完成 |
| P14 | 宿主多实例/容器隔离 + 热重载细粒度 | A21 通过 | 已完成 |
| P15 | 插件事件流扩展（session_event + SSE） | A22 通过 | 已完成 |
| P16 | 契约冻结：录制全量 fixture、`CONTRACT_VERSION` → `1.0.0` | A23 通过 | 已完成 |
| P17 | 文档、README、全量回归 + 两仓协同发布 | A9 与门禁全绿 | 已完成 |

> **并行性**：P6（sidecar）已完成，可先行联调；P2–P5（桌面接入）为一条链；P7–P8（审批/提问）共享挂起机制；P9–P10（鉴权/多租户）是横切关注点，建议在 P2 骨架后尽早插入（影响后续所有端点）；P11–P15（治理/存储/安全/宿主/事件）相对独立可并行；P16（契约冻结）必须在 P1–P15 全绿后收口；P17 最后。

## 十五、风险与备选

| 项 | 决策 | 备选（未采用） |
| --- | --- | --- |
| 适配方向 | rust 长出兼容层 | 改桌面适配原生契约（发布耦合、回滚困难） |
| 契约隔离 | 新前缀 + 请求体分流 | 全局改信封（破坏 0.2.1/0.2.2 契约） |
| 未覆盖端点 | 前缀内空态 + 降级头 | 404（桌面整页报错） |
| 鉴权 | 可选 `DSH_API_KEY` + 多 key 管理 | 复用插件 token（语义混淆） |
| SSE 事件 | 双 profile 并行，扩展走新事件名 | 统一改桌面事件名（破坏原生契约与回放） |
| 审批挂起 | run 阻塞 + 超时默认 deny | 异步审批后重跑（语义复杂、状态难一致） |
| 多租户 | 同库行级 `tenant_id` 隔离 | 分库/分实例（运维成本高，本版非目标） |
| 存储 | trait 注册表，内置 sqlite/memory | 引入第三方后端（违反不新增依赖） |
| 插件安全 | 清单签名 + 权限声明 + 路径沙箱 | JVM 沙箱重写（超出范围、边界已声明） |
| 契约冻结 | 只新增、原生双轨，最后升 1.0.0 | 一次性重写契约（破坏存量客户端） |
| CLI 解析 | 手写 `std::env::args()` | 引入 clap（违反不新增依赖） |
| ready 信号 | stdout 单行 JSON | 仅靠 HTTP 轮询（首启延迟高） |
| 关闭信号 | rust 捕获 SIGTERM，桌面 SIGTERM→SIGKILL 兜底 | 桌面直接 child.kill()（SIGKILL，孤儿进程） |

## 十六、参考源 alpha.4 增量（跨仓同步判定，2026-12-11）

> 基线：`dsh-v0.2.3-alpha.3`→`dsh-v0.2.3-alpha.4`（`da0d984253`，737 提交）。dsh-java 已按适用项完成无表变更实施；本仓按 sidecar 形态重新判定，不做机械移植。

### 16.1 适用性判定

| 上游项 | 本仓结论 | 理由 |
| --- | --- | --- |
| Session fork inclusive seq | 不移植 | 本仓无 fork / 父前缀概念，`seq` 仅作事件存储与增量回放游标；引入 fork 需独立提案与契约版本升级 |
| 工具 `environmentMode` 声明 | 采纳元数据 | `ToolDescriptor` 增加可选 `environmentMode`，对齐 Java `ToolEnvironmentSupport`；纯声明，ToolRegistry 注册/调用行为零变化 |
| compaction checkpoint handoff | 不移植 | 本仓无压缩引擎/摘要提示词；Java 侧 `BasicCompactionEngine` 已实现，桌面 E2E 探针负责验证约束保留 |
| session-store 原型名防护 | 不适用 | 事件载荷用 serde 反序列化为强类型结构，无 JS 原型链污染入口；不新增无调用方的过滤层 |

### 16.2 environmentMode 元数据设计

- `dsh-types` 新增 `ToolEnvironmentMode { Bound, Explicit, Independent }`，序列化为小写 `bound`/`explicit`/`independent`（对齐上游 TS 与 Java 枚举语义）。
- `ToolDescriptor` 增加 `#[serde(default, skip_serializing_if = "Option::is_none")] pub environment_mode: Option<ToolEnvironmentMode>`；缺省等价于 `independent`，旧载荷反序列化不受影响。
- `ToolDescriptor::new()` 保持原签名并默认 `None`；新增 `with_environment_mode()` 供内置工具显式声明。内置工具：`read_file` = BOUND，`ask_user_question`/`echo`/`clock` = INDEPENDENT。
- 契约只新增可选属性：`contracts/v1/common/tool.schema.json` 增加 `environmentMode` 枚举属性，`contracts/v1/common/enums.schema.json` 增加 `$defs.environmentMode`；`additionalProperties: true` 与 `CONTRACT_VERSION = "1.0.0"` 不变，不破坏 0.2.1/0.2.2 回放。
- 非目标：不把 environmentMode 用于调度、权限或远程执行；不改 SSE 事件、HTTP 端点与插件工具注册流程。

### 16.3 验证

- `cargo test -p dsh-types` 覆盖默认缺失、显式声明、小写序列化与未知值默认分支；`cargo test --workspace --all-features` 全量回归。
- `node contracts/tools/validate.mjs` 0 警告、`node contracts/tools/generate-openapi.mjs --check` 无差异。

### 16.4 实现收口（2026-12-12）

- 与 dsh-java 0.2.3 同日收口对齐：16.1 判定表与 16.2 设计维持不变，唯一采纳项 `environmentMode` 复核为零行为变化的纯元数据；不因 Java 侧的 fork / compaction / ToolDeclarationGuard / Notion·Linear Provider 实现而 reverse 判定（本仓无对应组件或能力面）。
- 收口仅做门禁复核与文档口径统一：全量 326 tests / 0 failed、clippy `-D warnings`、fmt、契约 0 警告、openapi 无差异；`CHANGELOG.md` 与 `llms.txt` 的过期描述同步修正。
- alpha.4 判定范围本身不新增依赖、模块、端点、schema 必填字段或数据库表；同日 P19 连接器（§3.8）为独立进度项，其 `aes-gcm`/`base64` 例外不属 alpha.4 采纳范围。产品版本 `0.2.3` / 契约 `1.0.0` 不变。
