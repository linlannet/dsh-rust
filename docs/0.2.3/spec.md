# DeepSeek Harness Rust v0.2.3 需求规格：综合交付版

> 主题：**桌面接入 + 能力补全**——让 dsh-desktop 可直接使用 rust 服务（External / Managed），并把原先顺延到 0.2.4 与「后续」的全部已知能力（审批矩阵、人工介入、鉴权多租户、事件治理、存储可插拔、契约冻结、插件安全、宿主多实例、热重载、会话导出审计、插件事件流扩展）一次性纳入本版。
>
> **范围声明**：本版不再保留 0.2.4 与独立「后续」版本——所有当前已知需要做的内容均在 0.2.3 交付。`docs/0.2.2/spec.md` 与 `docs/0.2.1/spec.md` 中标注「顺延 0.2.3/0.2.3+/后续」的条目，本规格逐一落实。

---

## 一、背景与目标

dsh-desktop（Tauri 2 + React 19）通过 HTTP/SSE 调用后端；rust 服务在 0.2.2 已具备 HTTP + ReAct + 插件宿主闭环，但与桌面的契约（路径、信封、事件名）不一致，且缺少审批、鉴权、数据治理等生产能力。0.2.3 一次性补齐：

1. **桌面可用**：rust 长出桌面认识的兼容面，桌面代码的兼容面不改；桌面可 External 直连或 Managed 托管 sidecar。
2. **运行可控**：审批与权限矩阵、人工介入、运行期挂起/恢复。
3. **接入安全**：完整鉴权体系、多租户隔离、插件签名/沙箱/权限声明。
4. **长期可运行**：事件归档/清理、会话导出/审计、可插拔存储后端。
5. **契约稳定**：兼容面新增 + 插件事件扩展后，契约从 `1.0.0-draft.1` 冻结升版到 `1.0.0`。
6. **宿主健壮**：插件宿主多实例/容器隔离、热重载细粒度控制。

## 二、用户路径

### 2.1 路径 A：External 复用

用户自行启动 `dsh-runtime`，桌面探测 127.0.0.1:8090 或读 `DSH_AGENT_URL` 后直连。适合已有自建服务、多客户端共享、调试。

### 2.2 路径 B：Managed sidecar（本版交付，跨仓协同）

桌面把 `dsh-runtime` 二进制作为 sidecar 打包，`start_agent` 拉起它，桌面关闭时优雅终止；随机 `X-API-Key` 注入。

```text
┌───────────────────────┐
│  dsh-desktop (0.2.3)  │  start_agent: 选端口 → 生成 key → spawn dsh-runtime
│                       │   --bind 127.0.0.1:<free> --api-key <rand> --data-dir <appdata>
│  Managed handle       │  就绪: 读 stdout 首行 {"event":"ready"} 或轮询 config/effective
│  (Rust child + pid)   │  通信: HTTP/SSE + X-API-Key
└───────────┬───────────┘  关闭: SIGTERM → 等 ≤10s → 必要时 SIGKILL
            ▼
┌───────────────────────┐
│  dsh-runtime (0.2.3)  │  收到 SIGTERM: 停监督器 → 停用插件 → 宿主优雅退出 → 排空 run → exit 0
└───────────────────────┘
```

### 2.3 路径 C：审批与人工介入

工具调用命中策略 → 生成审批单 → run 挂起 → 用户在桌面审批页批准/拒绝 → run 恢复或终止。模型提问 → 桌面弹问题卡片 → 用户回答 → 继续。

```text
RunEvent ──► Hook 判定需审批 ──► run 挂起(SSE approval) ──► 桌面审批 ──► resume/abort
RunEvent ──► 模型发起 question ──► SSE question ──► 桌面回答 ──► 继续推理
```

### 2.4 两条接入路径选型

| 场景 | 推荐路径 |
| --- | --- |
| 已有自建服务 / 多客户端共享 / 调试 | A（External） |
| 普通桌面用户开箱即用 | B（Managed） |
| 8090 被其它服务占用 | 显式 `DSH_AGENT_URL`（A）或让桌面选空闲端口（B） |

## 三、能力分层

按桌面依赖紧迫度分三档，0.2.3 全部交付：

### T0：对话必需（无则不可用）

桌面兼容面（`/api/harness/**` 信封 + 桌面 SSE profile + 会话/消息/取消）、`/api/harness/config/effective`、CORS、`DSH_API_KEY`、Managed sidecar 托管契约。

### T1：桌面已调用、必须有响应（无则功能残缺或报错）

- 插件页：`/api/harness/plugins` 列表与 activate/disable/enable 动作。
- 审批/提问运行时面：`/api/harness/approvals/runtime/pending`、`/api/harness/questions/runtime/pending`、`/api/harness/approvals/{id}/approve|reject`、`/api/harness/questions/{id}/answer`。
- 工作区与模型设置：`/api/agent/workspaces` CRUD（白名单内）、`/api/harness/settings/models*` 读写。
- 审批与权限矩阵：Hook 从静态决策升级为动态审批，工具策略可配置，运行期可挂起/恢复。
- 连接器账号：`/api/harness/connectors/**` 评估目录、账号状态、连接/回调/刷新/断开；5 个渠道 Provider（飞书/企业微信/钉钉服务端取号，Notion/Linear OAuth2），令牌 AES-256-GCM 密文缓存，与 dsh-java 0.2.3 `dsh-connector-providers` 行为对齐。

### T2：桌面高级域，本版以空态 + 降级头响应（不报错、不白屏）

数字人、设备配对、A2A、协作、频道、bot 等——桌面调用时返回空 `data` + `X-DSH-Degraded: 1`，`DSH_COMPAT_STRICT=1` 时 404。连接器已移出该面（T1 真实实现）。

### T3：本版新增的生产能力（不依赖桌面，但补齐服务可用性）

- 完整鉴权体系：`DSH_API_KEY` 多 key 管理、`Bearer` 校验、key 的增删查（管理端点）、免鉴权白名单。
- 多租户隔离：`tenant_id` 维度隔离会话/事件/插件配置（数据行级 + 路径前缀）。
- 事件归档/清理：按时间/容量归档旧事件到冷存储或删除，控制 DB 体积。
- 会话导出/审计：会话级 JSONL/文本导出、审计视图（只读分页）。
- 可插拔存储后端：`SessionRepository`/`EventLog` 抽象出后端 trait，SQLite 之外支持内存（已有）与可扩展接口。
- 插件安全：插件清单签名校验、运行沙箱（路径/资源限制）、权限声明（声明式 tool 访问范围）。
- 宿主多实例/容器隔离：`PluginHostSupervisor` 支持多实例、按插件隔离；热重载细粒度（单插件 reload 不影响其它）。
- 插件事件进 SSE/session_event：插件生命周期与调用事件写入会话事件流并扩展 SSE 事件（契约升版）。
- 契约冻结：以上契约变更录制通过后，`CONTRACT_VERSION` 从 `1.0.0-draft.1` 升为 `1.0.0`。

## 四、契约与不可变要求

1. `contracts/v1` 既有 schema 与字段**不可修改**；所有兼容面/扩展以**新增** schema 与路由实现。
2. 原生端点（`/api/agent/message`、`/api/agent/stream` 原生体、`/api/sessions/**`、0.2.2 插件管理端点）行为不变，原生契约测试继续守护。
3. 兼容面信封统一 `{code:"00000","info":"ok","data"}`；错误码 `A0400/A0401/A0404/A0409/A0500/A0503/A0504`。
4. 桌面 SSE profile：`RunEvent → meta/chunk/step_break/tool_result/approval/done/error`，`done` 必须带 `sessionId`。`approval` 由 P7 审批挂起产生，原生 `sse::encode` 不输出该事件。
5. `agentId ↔ sessionId`：identity（`sessionId = agentId`），首轮创建、后续复用。
6. 插件状态映射：`installed→REGISTERED, active→ACTIVE, inactive→DISABLED, failed→FAILED`。
7. CORS：手写中间件（不引 tower-http），默认 origin `tauri://localhost,http://tauri.localhost,http://localhost:1420`。
8. 托管契约（sidecar）：`--version`/`--help`、`--bind`/`--api-key`/`--data-dir` 覆盖、绑定后 stdout 单行 ready 信号、捕获 SIGTERM 优雅退出、退出码规范化。
9. **契约冻结**：本版所有新增契约（桌面兼容 schema、审批/提问 schema、插件事件扩展）录制并通过 `validate.mjs` + 回放后，`CONTRACT_VERSION` 升为 `1.0.0`；升版前不得发版。
10. 鉴权：`DSH_API_KEY` 配置后校验 `X-API-Key` 与 `Authorization: Bearer`，豁免 `GET /health`、`GET /api/harness/config/effective` 与 `GET /api/harness/connectors/accounts/{id}/oauth/callback`；未配置时行为与 0.2.2 一致。

## 五、非目标

本版把所有**已知**递延项纳入，因此以下不再作为非目标（均在范围内）：审批与权限矩阵、人工介入、完整鉴权体系、多租户、事件归档/清理、可插拔存储后端、插件安全、宿主多实例/容器隔离、热重载细粒度、会话导出/审计、插件事件流扩展、契约冻结 1.0.0。

本版明确**不做**（超出当前已知范围，留待未来按需新增）：

1. 数字人、设备配对、A2A 等桌面高级域的**真实实现**——只做空态降级面（T2）；连接器已在 0.2.3 交付真实实现（见 T1 连接器账号）。
2. 全新未枚举的能力面（"对齐参考源"中尚未具体化的项）——作为持续对齐跟踪，不在本版冻结范围。
3. 插件市场、远程分发、ClassLoader 沙箱（沿用 0.2.2 边界声明：宿主隔离不是安全边界，本版补的是 rust 侧的签名/路径/权限声明，不替代 JVM 沙箱）。
4. 跨机共享存储——SQLite 仍为单进程单文件；多租户是同库行级隔离，不是分布式。
5. 不引入第三方依赖（envelope/CORS/CLI 手写，复用 axum/tokio/rusqlite；新能力优先在现有分层内实现）。**例外**：连接器令牌加密使用 `aes-gcm` + `base64`（AEAD 不宜手写），仅进入 `dsh-infra`，见 `design.md` §3.8。

## 六、验收标准

| # | 能力 | 判定 |
| --- | --- | --- |
| A1 | External 接入 | 桌面启动后探测/指定 `DSH_AGENT_URL`，会话列表与历史正常 |
| A2 | 兼容信封 | 桌面所有 `/api/harness/*` 响应含 `code/info/data`，列表为数组 |
| A3 | 流式对话 | 桌面流式输出逐字出现，工具卡片正常显示与收口 |
| A4 | 取消 | 桌面停止按钮使服务端 run 结束，不残留 |
| A5 | 会话复用 | 同 `agentId` 多轮对话落同一会话，重启后列表一致 |
| A6 | 插件页 | 列表与状态映射正确，activate/disable 生效 |
| A7 | T1 降级 | 审批/提问/工作区/模型设置端点有响应不报错 |
| A8 | T2 降级 | 数字人/设备等高级域端点返回空态 + 降级头，桌面不白屏 |
| A9 | 原生契约回归 | 0.2.2 的测试全绿；原生端点行为不变 |
| A10 | sidecar 启动握手 | 模拟桌面 spawn：`--bind 127.0.0.1:0 --api-key <k>`，stdout 首行读到 `{"event":"ready",...}` 且 port 与实际监听一致；带 key 访问受保护端点通过、不带 key 401 |
| A11 | sidecar 优雅终止 | 发 SIGTERM，≤10s 内退出且 exit 0；插件宿主子进程随之退出，无孤儿进程 |
| A12 | sidecar 启动失败语义 | 无效配置启动，进程非零退出且 stderr 有中文错误 |
| A13 | 审批矩阵 | 配置策略后，命中工具调用生成审批单、run 挂起；批准后恢复、拒绝后终止；SSE 发出 `approval` 事件 |
| A14 | 人工介入 | 模型提问经 SSE `question` 到达桌面，用户回答后 run 继续；超时未答按策略处理 |
| A15 | 完整鉴权 | 多 key 增删查生效；Bearer 与 X-API-Key 均可；免鉴权白名单正确；错误 key 401 |
| A16 | 多租户隔离 | 不同 `tenant_id` 的会话/事件/插件配置互不可见；同库行级隔离无串数据 |
| A17 | 事件治理 | 归档/清理策略执行后 DB 体积受控；归档数据可查；清理不影响在途 run |
| A18 | 会话导出/审计 | 会话可导出为 JSONL；审计视图只读分页正确 |
| A19 | 可插拔存储 | 切换存储后端（sqlite ↔ memory）功能等价；后端 trait 可扩展 |
| A20 | 插件安全 | 未签名/签名不匹配的插件拒绝加载；越权工具调用被沙箱/权限声明拦截 |
| A21 | 宿主多实例/热重载 | 多实例按插件隔离正常；单插件热重载不影响其它在途调用 |
| A22 | 插件事件流 | 插件生命周期/调用事件进入 session_event 与 SSE；契约回放通过 |
| A23 | 契约冻结 | 新增契约全部录制通过；`CONTRACT_VERSION = "1.0.0"`；`/health` 与 `config/effective` 同步 |
| A24 | 连接器账号 | 桌面「扩展 → 连接器」在 Rust 运行时返回 7 条评估与非空账号列表；服务端取号类连接后 `CONNECTED`，OAuth 类回调换令牌成功且响应不含令牌；未知 `connectorId` 返回 `A0400`，未装配返回 `A0503` |

### 6.1 A13 审批与权限矩阵验收细则（P7）

1. **策略模型**：`ToolPolicy` 由 `rules[]` 与 `default` 组成；单条规则为 `{ tool, action: allow|deny|approve, arguments?: [{path, equals?, prefix?}], reason? }`；`tool` 支持 `*` 通配；参数条件按点号路径匹配 JSON 参数（`equals` 全等、`prefix` 字符串前缀）。规则按声明顺序**首个匹配生效**，未命中走 `default`；`default` 缺省为 `allow`，保证未配置策略时行为与 0.2.2 一致。
2. **判定顺序**：工具执行前依次经过「0.2.2 静态 Hook（`block`/`deny` 短路）→ 策略判定（`allow`/`deny`/`approve`）→ 执行体 → POST Hook」。静态 deny 命中时不得进入审批挂起。
3. **审批单**：`ApprovalTicket { id, run_id, session_id, tenant_id, tool_name, arguments, policy, created_at, status: pending|approved|rejected, resolved_at? }`；`policy` 记录命中的动作/规则摘要。
4. **挂起与恢复**：命中 `approve` 时生成审批单、`RunRegistry` 登记挂起槽（`run_id → oneshot::Sender<ApprovalDecision>`），run 阻塞等待。批准（可携带修改后的参数）后继续执行；拒绝后该工具调用以 `conflict` 失败、run 继续后续模型步；等待期间收到取消信号则 run 以 `cancelled` 终止。
5. **超时与关闭**：`DSH_APPROVAL_TIMEOUT_S`（默认 300）到期后按 `DSH_APPROVAL_ON_TIMEOUT`（`allow|deny`，默认 `deny`）处理，并清理审批单；服务关闭时所有在途挂起按 `deny` 处理，不允许 run 卡死。
6. **HTTP 契约**：
   - `GET /api/harness/approvals/runtime/pending` → 统一信封包裹 `RuntimeApproval[]`（`approvalId/sessionId/toolName/displayCommand?/arguments?/createdAt?`），按租户过滤（A16 生效后）。
   - `POST /api/harness/approvals/runtime/{approvalId}/resolve`（桌面端实际路径）→ body `{ verdict: "ALLOW_ONCE" | "ALLOW_SESSION" | "DENY" | "CANCEL", arguments?, reason? }`；`CANCEL` 在拒绝审批的同时取消该 run。
   - `POST /api/harness/approvals/{id}/approve|reject`（设计文档路径）→ 与 `resolve` 共用同一决策逻辑，`approve` 可携带修改后的 `arguments`。
   - 未知审批单 `A0404`，重复决策 `A0409`，未知 `verdict` `A0400`。
7. **SSE**：新增 `approval` 事件，载荷 `{approvalId, runId, toolName, arguments, policy}`；仅桌面 profile 输出，原生事件序列不变。
8. **策略管理**：`GET/PUT /api/harness/settings/policies`，需 `DSH_PLUGIN_ADMIN_TOKEN` 或回环访问；启动时从 `DSH_TOOL_POLICY` 指向的 JSON 加载，文件缺失/非法策略直接以非零码启动失败。
9. **兼容性**：未配置策略时不产生审批单；既有 `PluginHook` 静态决策与原生端点/事件保持不变。

## 七、跨仓协同（dsh-desktop 变更清单）

sidecar 与桌面兼容面的 rust 侧契约在本仓库交付；桌面侧需在 `dsh-desktop` 仓库 0.2.3 分支同步变更（不由本仓库提交，但必须同版本发布，否则对应路径不可用）：

1. `src-tauri/src/lib.rs` 的 `RuntimeHandle`：新增 `ManagedRust { child, pid, port, api_key }` 变体，`jar_path`/`JavaRuntime` 相关探测对 rust 二进制跳过。
2. `start_agent` Managed 分支：选空闲端口 → 生成随机 key → spawn `dsh-runtime`（`--bind`/`--api-key`/`--data-dir`）→ stdout 管道读 ready 行、stderr → 日志 → 注入模型环境变量。
3. 就绪判定：优先读 stdout 首行 JSON（5s 超时回退 `config/effective` 轮询），解析 port。
4. 终止逻辑：先发 SIGTERM、等 ≤10s、再 SIGKILL 兜底；清理运行时标记文件。
5. 打包：附带目标平台 `dsh-runtime` 二进制。
6. 探测优先级：保留 External 探测；无外部服务时走 Managed 拉起；`DSH_AGENT_MODE` 继续有效。（0.2.3 桌面实现：Managed 默认仍为 Java JAR——连接器 / EMIS / Bot / 数字人由 dsh-java 提供；`DSH_AGENT_RUNTIME=rust` 或 `DSH_RUST_BIN` 显式启用 Rust sidecar，Java 运行时 / JAR 缺失时自动回退 Rust。）
7. 审批/提问 UI：消费新增 SSE 事件（`approval`/`question`）与运行时端点；T2 高级域调用失败时优雅降级。

桌面侧变更完成后，需在 `dsh-desktop` 仓库补端到端冒烟：Managed 拉起 → 对话 → 审批挂起/恢复 → 关闭桌面 → 确认无孤儿进程。

## 八、风险

| 风险 | 影响 | 缓解 |
| --- | --- | --- |
| 版本范围过大 | 交付周期拉长、质量风险 | 按 P1–P17 分阶段交付，每阶段独立门禁；sidecar(P6) 已完成可先行联调；契约冻结(P16) 收口前不发版 |
| 契约升版破坏既有用户 | 1.0.0 冻结后 0.2.1/0.2.2 契约需兼容 | 既有 schema/字段不可变，只新增；原生端点双轨并存；提供版本协商（`config/effective` 返回 contractVersion） |
| 桌面版本继续演进 | 兼容面漂移 | 兼容面以桌面 0.2.3 为基线冻结，新增端点走 T2 空态 |
| sidecar 被 SIGKILL 硬杀 | 插件宿主子进程变孤儿、在途 run 未落库 | rust 捕获 SIGTERM 优雅退出；桌面先 SIGTERM 再兜底 SIGKILL；smoke 测试守护 A11 |
| 桌面读取 ready 行与日志重定向冲突 | stdout 被重定向导致读不到 ready | Managed 模式 stdout 用管道、仅 stderr 进日志；ready 行读取有 5s 超时回退到 HTTP 轮询 |
| 多租户同库隔离漏数据 | 安全/合规问题 | 行级 `tenant_id` 强制过滤 + 集成测试断言跨租户不可见；存储后端 trait 统一拦截 |
| 审批挂起导致 run 卡死 | 用户体验 | 挂起有超时与默认策略；SSE 心跳保活；桌面可显式拒绝 |
| 插件事件扩展改变 SSE 契约 | 原生客户端解析失败 | 扩展事件走新增事件名，原生 `sse::encode` 不变；客户端按事件名白名单忽略未知 |

## 九、参考源 alpha.4 同步（2026-12-11）

### 9.1 Business Rules

1. 上游 `dsh-v0.2.3-alpha.4` 的四项中，本仓只采纳工具执行环境声明；fork、compaction handoff、session-store 原型名防护均判定为不适用（见 design §16.1），不新增无对应组件的功能。
2. `ToolDescriptor` 的 `environmentMode` 为可选元数据：缺省等价于 `independent`；`bound` 表示触本机文件/进程/桌面，`explicit` 为保留位。
3. 声明只用于跨进程工具目录的一致性表达；ToolRegistry 注册、调用、审批与 SSE 事件行为不得变化。
4. 契约仅新增可选字段与枚举定义，不得修改既有必填字段、事件名或 `CONTRACT_VERSION`。

### 9.2 Acceptance Criteria

1. [旧载荷] 不含 `environmentMode` 的工具描述反序列化成功，序列化时不输出该字段。
2. [显式声明] `read_file` 声明为 `bound`，`ask_user_question`/`echo`/`clock` 声明为 `independent`；契约 JSON 输出小写枚举值。
3. [契约] `contracts/v1/common/tool.schema.json` 与 `enums.schema.json` 校验通过，OpenAPI 生成无差异，回放用例全绿。
4. [回归] `cargo test --workspace --all-features` 与 clippy/fmt 门禁通过。

### 9.3 实现收口（2026-12-12）

1. 9.1/9.2 全部满足并保持零行为变化；三项不适用判定（fork inclusive seq / compaction handoff / session-store 原型名防护）维持，不新增无对应组件的能力。
2. 全量门禁复核通过：326 tests / 0 failed、契约 76 schema / 180 refs / 35 fixtures / 0 warnings、openapi `--check` 无差异。
3. 产品版本 `0.2.3`、契约版本 `1.0.0` 不变；本次为收口与文档口径统一，无新增 schema 字段或端点。
