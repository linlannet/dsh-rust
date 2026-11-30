# dsh-rust v0.2.3 发布说明（P17 收口）

> 状态：**P1–P18 已完成（桌面 Managed 拉起已协同合入，GUI 冒烟通过），待打 tag 发布**｜发布日期：待与 `dsh-desktop` 协同发布｜上一版本：v0.2.2
>
> 契约版本：`1.0.0`（P16 冻结）｜产品版本：`0.2.3`
>
> 主题：**桌面接入 + 能力补全**——在不破坏原生契约的前提下补齐桌面兼容面、审批与人工介入、鉴权与多租户、事件治理、可插拔存储、插件安全，并冻结契约 `1.0.0`。

## 一、亮点

1. **桌面兼容层**：`/api/harness/**` 统一 `{code,info,data}` 信封与 `A0xxx` 错误码，新增 CORS、`X-DSH-Degraded` 降级面与桌面 SSE profile；`dsh-desktop` 可以 External 直连或 Managed sidecar 两种方式接入。
2. **双契约并存**：同一 `POST /api/agent/stream` 同时接受桌面体（`message`）与原生体（`content`），分别走桌面事件白名单与 0.2.2 原生事件序列；原生契约不回退。
3. **Sidecar 托管契约**：`--version/--help/--bind/--api-key/--data-dir`、stdout 单行 ready、SIGTERM 优雅关闭与退出码约定，满足 Tauri Managed 模式拉起与回收。
4. **审批与权限矩阵**：`ToolPolicy` 支持 `*` 通配与参数条件；命中 `approve` 时挂起 run，批准/拒绝后恢复或终止，超时按策略收口。
5. **人工介入**：模型调用 `ask_user_question` 发起提问，run 挂起等待；回答或跳过都作为工具结果继续推理，超时自动跳过。
6. **鉴权与多租户**：多 API Key、`X-API-Key`/`Bearer` 双通道、管理端点与免鉴权白名单；`tenant_id` 行级隔离会话、事件与插件配置。
7. **长期运行能力**：事件按时间归档/清理、会话 JSONL 导出与只读审计视图；`sqlite`/`memory` 存储后端可切换。
8. **插件治理**：清单验签、权限与路径校验、宿主实例池、单插件热重载、插件生命周期与调用事件进入会话事件流与桌面 SSE。
9. **运行时模型设置**：渠道泛化为任意 OpenAI 兼容服务，桌面「设置 → 模型」可新增/编辑/启用/删除渠道并同步上游模型列表；配置原子落盘 `models.json`（Unix 0600）重启保留，激活后下一步即生效，无需修改启动环境或重启服务。

## 二、新增能力

### 2.1 桌面兼容面

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/harness/config/effective` | 版本、契约版本与能力集，桌面健康检查使用 |
| GET | `/api/harness/console/sessions` | 会话摘要列表（`limit/offset`） |
| GET | `/api/harness/console/sessions/{id}/messages` | 会话历史消息投影 |
| POST | `/api/agent/stream` | 含 `message` 的请求体分流到桌面 SSE profile |
| POST | `/api/agent/{agentId}/cancel` | 按 `agentId` 取消运行 |
| GET | `/api/harness/plugins` | 桌面数组形态插件列表 |
| POST | `/api/harness/plugins/activate` | 激活插件 |
| POST | `/api/harness/plugins/{id}/enable｜disable｜reload｜deactivate｜uninstall` | 插件生命周期动作 |
| POST | `/api/harness/plugins/analyze-jar｜analyze-maven` | 插件分析（本版返回可读提示） |
| GET/POST | `/api/agent/workspaces` | 工作区列表/创建（沙箱根白名单内） |
| PATCH/DELETE | `/api/agent/workspaces/{name}` | 工作区重命名/删除 |
| GET/POST | `/api/harness/settings/models` | 列出/新增或更新模型渠道（运行时生效，落盘 `DSH_MODELS_FILE`） |
| POST | `/api/harness/settings/models/active` | 切换当前生效渠道 |
| POST | `/api/harness/settings/models/discover` | 代理上游模型列表（openai/anthropic/ollama） |
| DELETE | `/api/harness/settings/models/{channelCode}` | 删除渠道；删除生效渠道后晋升首个启用渠道 |
| GET | `/api/harness/runtime/models` | 运行时可用模型（仅启用且已选模型，不含 key/baseUrl） |
| GET | `/api/harness/channels/presets` | 渠道预设（本版空态） |

未命中的 `/api/harness/*` 返回空态并带 `X-DSH-Degraded: 1`；`DSH_COMPAT_STRICT=1` 时改为 404。CORS 允许 `GET/POST/PUT/PATCH/DELETE/OPTIONS`，支持桌面工作区重命名。

### 2.2 审批与策略

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/harness/approvals/runtime/pending` | 待审批列表（按租户过滤） |
| POST | `/api/harness/approvals/runtime/{id}/resolve` | 桌面路径，`verdict=ALLOW_ONCE｜ALLOW_SESSION｜DENY｜CANCEL` |
| POST | `/api/harness/approvals/{id}/approve｜reject` | 设计路径，`approve` 可携带修改后的参数 |
| GET/PUT | `/api/harness/settings/policies` | 读取/替换工具策略（需管理 token 或回环） |

- 判定链：PRE Hook 短路 → 策略（`allow`/`deny`/`approve`）→ 工具执行 → POST Hook。
- 未配置策略时 `default=allow`，行为与 0.2.2 一致。
- 审批超时默认 `deny`；服务关闭时在途审批统一拒绝，run 不卡死。

### 2.3 人工介入

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/harness/questions/runtime/pending` | 待回答问题列表 |
| POST | `/api/harness/questions/runtime/{id}/answer` | 桌面路径，提交回答 |
| POST | `/api/harness/questions/{id}/answer｜skip` | 设计路径 |

- 模型调用内置工具 `ask_user_question` 触发，run 挂起并发出 `QuestionAsked`。
- 桌面 SSE 新增 `question` 事件；原生 `sse::encode` 跳过该事件。
- 回答/跳过均作为工具成功结果让 run 继续；超时按跳过处理，取消则终止运行。

### 2.4 Sidecar 托管

- `--version` / `--help` / `--bind` / `--api-key` / `--data-dir`；未知参数中文报错并 `exit 2`。
- 监听成功后 stdout 输出单行 JSON ready，日志走 stderr。
- SIGTERM 优雅关闭；配置/绑定错误 `exit 1`，正常关闭 `exit 0`。
- 提供 Unix `sidecar-smoke`：spawn → ready → 鉴权 401/200 → SIGTERM → exit 0，无孤儿进程。
- 桌面 0.2.3 协同：Managed 默认仍为 Java JAR（连接器 / EMIS / Bot / 数字人由 dsh-java 提供），`DSH_AGENT_RUNTIME=rust` / `DSH_RUST_BIN` 显式启用本 sidecar，Java 不可用时自动回退 Rust；发布包随 `resources/agent/dsh-runtime` 一起打包。

### 2.5 鉴权与多租户

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/harness/settings/api-keys` | 列出 Key 元信息（仅掩码与指纹） |
| POST | `/api/harness/settings/api-keys` | 新增 Key |
| DELETE | `/api/harness/settings/api-keys` | 按指纹删除 Key |

- `DSH_API_KEY` / `DSH_API_KEYS` / `DSH_API_KEYS_FILE` 支持多 Key 与 `key[:tenant]` 映射；`X-API-Key` 与 `Authorization: Bearer` 均可。
- 免鉴权白名单：`GET /health`、`GET /api/harness/config/effective`；未配置 Key 时与 0.2.2 一样放行。
- `X-Tenant-Id` 决定租户（缺省 `default`）；会话、事件与插件配置按 `tenant_id` 行级隔离，跨租户按不存在处理。

### 2.6 事件治理、导出与审计

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/sessions/{sessionId}/events` | 按 `seq` 分页回放 |
| GET | `/api/sessions/{sessionId}/export` | 导出为 JSONL |
| GET | `/api/audit/sessions` | 只读审计视图（分页） |

- `DSH_EVENT_RETENTION_DAYS` 到期归档为 `<tenant>/<YYYY-MM-DD>.jsonl` 后清理；删除前二次校验在途 run。
- `DSH_EVENT_ARCHIVE_BEFORE_CLEAN` 控制清理前是否归档。

### 2.7 可插拔存储

- `DSH_STORE=sqlite｜memory`；`DSH_DB_PATH` 指定 SQLite 文件，`memory` 为回滚通道。
- `SessionRepository` / `EventLog` 由后端 trait 统一拦截租户与归档逻辑，新增后端仅需实现端口。

### 2.8 插件安全、宿主池与热重载

- 清单 HMAC-SHA256 验签（`DSH_PLUGIN_REQUIRE_SIGNATURE` + `DSH_PLUGIN_VERIFY_KEYS`）、权限声明与 `sourcePath` 路径白名单。
- `DSH_PLUGIN_HOST_INSTANCES` 支持多实例按插件哈希路由；`DSH_PLUGIN_CONTAINER_MODE=process` 为每实例独立子进程（`docker` 仅预留）。
- `POST /api/harness/plugins/{id}/reload` 单插件热重载，不影响其它在途调用。
- 插件生命周期与工具调用写入会话事件流（`plugin_lifecycle` / `plugin_tool_call`），并进入桌面 SSE。

### 2.9 契约冻结

- `CONTRACT_VERSION`、`contracts/VERSION`、`fixtures/index.json` 与 OpenAPI `info.version` 统一为 `1.0.0`。
- 既有 `contracts/v1` schema/字段不变，新增能力只做增量；原生端点双轨并存。
- 契约统计：**70 schema / 159 refs / 32 fixtures / 0 warnings**。

### 2.10 新增配置

| 环境变量 | 默认 | 说明 |
| --- | --- | --- |
| `DSH_API_KEY` | 空 | 单一访问密钥；配置后启用校验 |
| `DSH_API_KEYS` | 空 | 逗号分隔多 Key，支持 `key[:tenant]` |
| `DSH_API_KEYS_FILE` | 空 | Key 文件（每行 `key[:tenant]`，支持注释） |
| `DSH_DEFAULT_TENANT` | `default` | 未上报租户时的归属 |
| `DSH_CORS_ORIGINS` | 空（回显） | 允许的 Origin 列表 |
| `DSH_COMPAT_STRICT` | `0` | 关闭 `/api/harness` 兜底，未命中直接 404 |
| `DSH_TOOL_POLICY` | 空 | 工具策略 JSON 文件路径 |
| `DSH_APPROVAL_TIMEOUT_S` | `300` | 审批/提问等待超时，必须大于 0 |
| `DSH_APPROVAL_ON_TIMEOUT` | `deny` | 审批超时动作：`allow｜deny` |
| `DSH_EVENT_RETENTION_DAYS` | `0` | 事件保留天数，0 表示不清理 |
| `DSH_EVENT_ARCHIVE_BEFORE_CLEAN` | `1` | 清理前是否归档 |
| `DSH_EVENT_ARCHIVE_DIR` | `./data/archive` | 归档目录 |
| `DSH_PLUGIN_REQUIRE_SIGNATURE` | `0` | 是否强制插件清单验签 |
| `DSH_PLUGIN_VERIFY_KEYS` | 空 | 验签密钥列表（逗号分隔） |
| `DSH_PLUGIN_ENFORCE_PERMISSIONS` | `0` | 是否强制插件权限声明 |
| `DSH_PLUGIN_HOST_INSTANCES` | `1` | 宿主实例数（至少 1） |
| `DSH_PLUGIN_CONTAINER_MODE` | `process` | `none｜process`（`docker` 未实现） |

## 三、P17 收口专项

### 3.1 文档与发布面

- 刷新 `README.md` / `README.en.md`、`AGENTS.md`、`llms.txt` 至 0.2.3 能力面与配置项。
- 补齐 `docs/0.2.3/` 的发布说明（中英）与开发说明，并在本文件中完成 P17 收口结论。

### 3.2 与 dsh-java 端点联调

使用 OpenAI 兼容 mock 模型（`127.0.0.1:28080`），同时拉起 dsh-rust（`8091`，FakeModel + memory）与 dsh-java（`8092`，standalone + H2），逐项对照健康检查、配置、会话、消息、SSE、取消、插件、审批、工作区与鉴权面。

**联调发现并修复 2 个缺陷：**

1. **桌面对话未按 `agentId` 复用会话**：桌面流分支此前传入空 `session_id`，同一 `agentId` 每轮都会新建会话，历史无法续接，违反 0.2.3 规格 A5。已改为 `sessionId = agentId`，并新增集成测试覆盖「同 agentId 两轮只落一个会话」。
2. **CORS 预检缺少 `PATCH`**：桌面重命名工作区走 `PATCH /api/agent/workspaces/{name}`，原 `Access-Control-Allow-Methods` 不含 `PATCH`，WebView 预检会被拦截。已补齐 `PATCH`。

**两端差异（按各自设计保留，不影响桌面接入）：**

| 项 | dsh-rust | dsh-java |
| --- | --- | --- |
| `GET /health` | 200，含产品与契约版本 | 未提供该路径 |
| 原生 `POST /api/agent/message` | 原生体 `content[]`，无信封 | `message` 字符串，带信封 |
| 插件页 | 未配置宿主时降级 `A0503` | Java 原生插件可管理 |
| 模型写操作 | 返回 `A0400`，提示重启配置 | 支持运行时保存 |
| 工作区 | 沙箱根下目录 | 独立 `./workspaces` |
| 取消未知 agent | `A0404/404` | `00000` 幂等 |

桌面只依赖流式 `message` 体与 `/api/harness/**` 信封，上述差异均不阻塞 External / Managed 接入。

### 3.3 验证结果

| 门禁 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | 通过 |
| `cargo test --workspace --all-features` | **306 passed / 0 failed** |
| `node contracts/tools/validate.mjs` | **70 schema / 159 refs / 32 fixtures / 0 warnings** |
| `node contracts/tools/generate-openapi.mjs --check` | 无差异 |
| `sidecar-smoke`（Unix） | spawn → ready → 鉴权 401/200 → SIGTERM → exit 0；启用 MockHost 时宿主子进程同期回收 |
| 桌面 GUI 冒烟（ManagedRust） | dev 构建拉起 → 对话 → 审批挂起/恢复 → `done` → 优雅退出，无孤儿进程 |
| 分层检查 | `dsh-domain` 未引入 tokio/axum/rusqlite |
| 端点联调 | 健康、会话、SSE、工具、审批、鉴权链路均按预期 |

## 四、行为变化与升级指南

- **破坏性变更**：`GET /api/harness/plugins` 由 0.2.2 的 `{plugins,hostAvailable}` 对象改为桌面数组信封 `data: HarnessPlugin[]`。
- 桌面流 `sessionId` 固定等于 `agentId`；同 `agentId` 多轮复用同一会话，历史可续接。
- 原生插件管理端点（`/api/harness/plugins/install` 等）保持 0.2.2 契约，不加信封。
- 原生 SSE 事件序列不变；`approval`/`question`/`plugin_tool_call` 仅出现在桌面 profile。
- 未配置 `DSH_TOOL_POLICY` 时不产生审批；未配置 `DSH_API_KEY` 时不校验，External 开箱即用。
- 升级步骤：替换二进制 → 保留 `DSH_DB_PATH`（默认 `./data/dsh-rust.db`）→ 启动后核对 `/health.contractVersion = 1.0.0` → 桌面端确认会话历史与工作区可用。
- 发版动作：产品版本号 `0.2.2 → 0.2.3`，同步 `/health`、`config/effective` 与 README，并在 `CHANGELOG.md` 记录本版全部变更。

## 五、契约与兼容性

- 新增桌面信封/DTO、审批、策略、提问、API Key、插件重载、审计导出与插件事件 schema，并同步再生成 `v1/openapi.yaml`。
- 0.2.1/0.2.2 原生契约用例保持全绿；既有字段未修改，仅做增量。
- `contractVersion` 已冻结为 `1.0.0`；`/health` 与 `config/effective` 同步返回。

## 六、已知限制

- DeepSeek 等真实模型未做端到端联调，默认仍为 FakeModel；启动环境只决定种子渠道，之后可在模型页运行时切换。
- 桌面审批/提问 UI 与 Managed（Java/Rust）拉起已随 `dsh-desktop` 0.2.3 同版本合入并完成 GUI 冒烟；多租户 UI 仍为后续版本。
- 插件签名使用共享密钥 HMAC-SHA256（本版不新增依赖），非公钥信任链；如需分发信任体系需另行替换。
- 容器隔离仅交付 `process`，`docker` 等运行时仅预留接口。
- T2 高级域（数字人、设备、A2A、协作、频道、bot 等）为降级空态，不是真实实现。
- 多租户为同库行级隔离，SQLite 仍为单进程单文件，不支持跨机共享存储。
