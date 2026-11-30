# DeepSeek Harness Rust v0.2.2 需求规格

> 版本：`v0.2.2` | 状态：**已交付** | 基线：v0.2.1 | 契约版本：`1.0.0-draft.1`
>
> 主题：**接入插件宿主**——通过 stdio JSON-RPC 驱动独立 JVM 宿主，把插件注册的工具、Hook 与提示词接入既有 ReAct 循环。

## **1. 组件定位**

### **1.1 核心职责**

1. 作为 JSON-RPC 客户端，管理一个（0.2.2 为单实例）独立插件宿主进程的生命周期：启动、握手、安装、激活、停用、关闭。
2. 把宿主 `tools/list` 返回的工具转换为 `dsh-domain::Tool`，注册进 `ToolRegistry`，供 ReAct 循环调用。
3. 在工具执行前后触发 PRE/POST Hook，按宿主决策允许或阻断调用。
4. 收集宿主注册的系统提示词段落，按 `order` 拼接进模型请求首条 system 消息。
5. 对外提供插件安装与状态查询的 HTTP 管理端点。

### **1.2 核心输入**

| 输入 | 来源 | 说明 |
| --- | --- | --- |
| 插件安装请求 | `POST /api/harness/plugins/install` | `pluginId`、`pluginVersion`、`runtimeType`、`sourcePath`、`entrypoint` |
| 宿主进程命令 | 配置 `DSH_PLUGIN_HOST_CMD` / `DSH_PLUGIN_HOST_ARGS` | program + args 数组，不经 shell |
| 工具描述 | 宿主 `tools/list` | `dsh.v1.common.tool` 结构 |
| Hook 决策 | 宿主 `hooks/invoke` | `allow` / `block` / `deny` + `reason`（`block` 与 `deny` 同义阻断） |
| 提示词段落 | 宿主 `prompts/register` | `name`、`order`、`text` |
| 插件事件 | 宿主 `events/publish` | 仅记录，不进入会话事件与 SSE |

### **1.3 核心输出**

1. `ToolRegistry` 中带 `plugin__` 前缀的工具集合。
2. 每次工具调用的 Hook 决策结果（阻断时以 `ToolCallStatus::Failed` + `conflict` 呈现）。
3. 注入模型请求的系统提示词。
4. 插件与宿主的状态视图（`GET /api/harness/plugins`）。

### **1.4 职责边界**

本版**不做**：

1. 审批与权限矩阵（顺延 0.2.3）；Hook 只做静态策略阻断，不产生人工审批单。
2. 插件市场、远程分发、签名校验、ClassLoader 沙箱（契约 §边界已声明不是安全边界）。
3. 插件事件写入 `session_event` 或 SSE 事件流（会破坏 1.0.0-draft.1 的 12 类事件与 4 类 SSE 事件契约）。
4. 多宿主实例、宿主间隔离与容器化编排。
5. 插件工具结果的结构化 schema 校验（仅做 JSON 形态与体积上限校验）。

## **2. 领域术语**

| 术语 | 定义 |
| --- | --- |
| 插件宿主 | 独立 JVM 进程，复用 `JavaHarnessPlugin`、`PluginContext`、`URLClassLoader` |
| RPC 信封 | `contracts/v1/plugin-host/envelope.schema.json` 定义的 JSON-RPC 2.0 四类外形 |
| 握手 | `initialize` → `notifications/initialized`，协商 `protocolVersion` |
| 工具桥 | 把宿主工具描述映射为 `Tool` 并在调用时转发 `tools/call` 的适配层 |
| PRE/POST Hook | 工具执行前/后由宿主裁决是否继续 |
| 提示词段落 | 带 `order` 的 system 文本，按序拼接 |
| 插件状态 | `installed` / `active` / `inactive` / `failed` |
| 协议版本 | `dsh-plugin-host/1` |

## **3. 角色与边界**

### **3.1 核心角色**

| 角色 | 职责 |
| --- | --- |
| Runtime（本服务） | 启动并驱动宿主、维护请求关联、注册工具、执行 Hook 与提示词注入 |
| 插件宿主 | 加载插件、实现 10 个 RPC 方法、把异常转为 JSON-RPC error 或 `isError` |
| 插件（JAR） | 提供工具/Hook/提示词实现，无需改动代码 |
| 管理员 | 调用安装与状态端点 |

### **3.2 外部系统**

- JVM 运行时与插件宿主可执行文件（部署方提供）。
- 既有 `contracts/v1/plugin-host` 与 `contracts/v1/plugin-manifest` 契约。

### **3.3 交互上下文**

1. **启动期**：Runtime 拉起宿主 → `initialize` → `notifications/initialized` → `plugin.status` 恢复已安装插件 → `tools/list` 注册工具。
2. **安装期**：`plugin.install` → `plugin.activate` → `tools/list` 增量注册 → 刷新 `GET /api/harness/plugins`。
3. **运行期**：`hooks/invoke(PRE)` → `tools/call` → `hooks/invoke(POST)`。
4. **故障期**：宿主退出 → 在途请求以 `unavailable` 失败 → 退避重启 → 重新握手与注册。

## **4. DFX 约束**

### **4.1 性能**

1. 本地握手（含 `initialize` + `tools/list`）≤ 1s；超过 `DSH_PLUGIN_HOST_START_TIMEOUT_MS` 视为启动失败。
2. 工具桥自身开销（不含插件执行）≤ 5ms/次；工具描述缓存，不逐次请求 `tools/list`。
3. 单宿主并发在途请求上限默认 8，超限排队而非无限开线程。

### **4.2 可靠性**

1. 宿主崩溃不得带崩主进程；受影响工具调用返回 `unavailable`，内置工具继续可用。
2. 请求与响应按 `id` 关联；未知 `id` 的响应丢弃并记日志，不得错配。
3. 超时、取消、宿主退出都必须有明确错误码，不得挂起等待。
4. 重启退避：1s、2s、4s…上限 30s，连续失败 5 次后停止自动重启并标记 `failed`。

### **4.3 安全性**

1. 启动命令必须以 program + args 数组传递，禁止拼接 shell 字符串。
2. 安装路径必须落在 `DSH_PLUGIN_ROOT` 之内（规范化后前缀校验）。
3. 单条响应体积上限 256 KiB；超限按 `invalid_response` 处理并断开连接。
4. 日志不得输出 `DEEPSEEK_API_KEY`、插件参数原文（仅输出键名与截断摘要）。

### **4.4 可维护性**

1. 传输层抽象为 trait，stdio 为首个实现，后续可替换为 socket/TLS。
2. 协议版本不匹配时拒绝启动宿主，不做静默降级。
3. RPC 方法名、参数结构以契约文件为准，代码不自行发明字段。

### **4.5 兼容性**

1. 协议版本 `dsh-plugin-host/1`；宿主需零改造接入。
2. 0.2.1 的 HTTP/SSE 契约、事件 12 类定义、回放端点行为保持不变。

## **5. 核心能力**

### **5.1 协议与握手**

**Business Rules**

1. 传输为 stdio，换行分隔 JSON；每行一个完整 JSON-RPC 2.0 消息。
2. 启动后必须先 `initialize`，收到成功响应再发 `notifications/initialized`，之后才允许业务方法。
3. 宿主返回的 `protocolVersion` 不是 `dsh-plugin-host/1` 时，终止该进程并标记 `failed`。
4. `capabilities` 缺失的能力对应方法不得调用（例如无 `hooks` 则跳过 Hook）。

**Acceptance Criteria**

1. [正常宿主启动] → [日志出现握手成功与能力列表，工具完成注册]
2. [宿主返回错误协议版本] → [不注册任何工具，状态 `failed`，错误可读]

### **5.2 生命周期**

**Business Rules**

1. 状态机：`installed` → `active` → `inactive`；任一步失败进入 `failed`，`failed` 只允许通过重新 `install` 恢复。
2. `plugin.install` 只登记与校验，不加载类；`plugin.activate` 才加载并执行 `onStart`。
3. `plugin.deactivate` 执行 `onStop`、注销注册项、关闭 ClassLoader；重复停用幂等返回 `inactive`。
4. 激活成功或停用后必须刷新工具注册表与提示词集合。

**Acceptance Criteria**

1. [安装后激活] → [`GET /api/harness/plugins` 中该插件 `active` 且工具数量 > 0]
2. [停用激活中的插件] → [其工具立即从 `ToolRegistry` 移除，调用返回 `not_found`]
3. [重复激活] → [幂等返回当前状态，不重复执行 `onStart`]

### **5.3 工具桥接**

**Business Rules**

1. 工具名规范 `plugin__{pluginId}__{toolName}`；与内置工具或其他插件冲突时跳过该工具并记 `warn`，不阻断其它工具注册。
2. 宿主 `content` 数组转换为 `JsonValue`（文本块拼接为字符串，其余按原结构保留）；`isError: true` 映射为 `ToolCallStatus::Failed`。
3. 工具调用超时 `DSH_PLUGIN_TOOL_TIMEOUT_MS`（默认 30s），超时返回 `timeout`，不重试。
4. 宿主未运行时调用插件工具返回 `unavailable`；取消运行时不再向宿主发起新请求。
5. 工具调用必须异步执行，不得占用阻塞线程池等待外部进程。

**Acceptance Criteria**

1. [模型请求插件工具] → [宿主收到 `tools/call`，结果回填会话，SSE 出现 `tool_call` 两次]
2. [宿主返回 `isError`] → [会话记录失败工具消息，运行继续下一步]
3. [宿主被杀] → [在途调用 `unavailable`，后续运行仍可用内置工具]

### **5.4 Hook**

**Business Rules**

1. PRE Hook 在工具执行前调用，返回 `block` 或 `deny` 时不执行工具，直接以 `conflict` 失败并回填观察结果。
2. POST Hook 在工具执行后调用，仅用于通知，其 `deny` 不改变已完成的结果。
3. Hook 超时或宿主不可用时**放行**（fail-open），并记 `warn`；不因 Hook 故障中断运行。
4. Hook 只对插件工具与内置工具统一生效；`pluginId` 为空表示全局 Hook。

**Acceptance Criteria**

1. [PRE 返回 `deny`] → [工具未执行，`tool_calls[0].status=failed`，错误码 `conflict`]
2. [Hook 超时] → [工具正常执行，日志有 warn]

### **5.5 提示词**

**Business Rules**

1. `prompts/register` 注册的段落按 `order` 升序拼接，`order` 相同按注册顺序。
2. 拼接结果作为**首条 system 消息**插入模型请求，不修改会话持久化的用户/助手消息。
3. 插件停用后其段落立即失效。
4. 单段落上限 32 KiB，总上限 128 KiB，超限截断并 `warn`。

**Acceptance Criteria**

1. [注册两段提示词] → [模型请求首条为 system，内容按 `order` 拼接]
2. [停用插件] → [下一轮模型请求不再包含该段落]

### **5.6 事件**

**Business Rules**

1. 0.2.2 只消费宿主主动推送的 `events/publish` 通知，写入 `tracing` 日志。
2. 不写入 `session_event`，不进入 SSE 事件流，避免破坏既有契约。
3. `events/subscribe` 仅保留协议位，Runtime 在 0.2.2 不主动订阅。

**Acceptance Criteria**

1. [宿主推送事件] → [日志出现事件名与来源，`session_event` 条数不变]

### **5.7 故障隔离与恢复**

**Business Rules**

1. 宿主启动失败不影响服务可用性；插件工具不可用，内置工具照常。
2. 崩溃后按退避策略重启；重启成功后重新握手、`plugin.status` 对账、`tools/list` 全量刷新。
3. 重启期间到达的插件工具调用直接返回 `unavailable`，不做排队重放。
4. 关闭服务时先停用所有插件，再终止宿主进程，最后等待退出（上限 5s）。

**Acceptance Criteria**

1. [运行中杀掉宿主] → [服务不退出，插件工具 `unavailable`，内置工具可用]
2. [宿主重启成功] → [插件工具恢复可调用，工具数量与重启前一致]
3. [关闭服务] → [日志出现停用与终止宿主，无残留子进程]

### **5.8 HTTP 管理端点**

**Business Rules**

1. `POST /api/harness/plugins/install`：请求体复用 `contracts/v1/http/plugin-install.request.schema.json`；成功后调用 `activate`，响应返回插件状态与工具数量。
2. `GET /api/harness/plugins`：返回全部插件状态；宿主不可用时返回空列表并带 `hostAvailable=false`。
3. `POST /api/harness/plugins/{pluginId}/deactivate`：停用并注销；重复停用返回当前状态。
4. 非法 `pluginId`、`sourcePath` 越界返回 `invalid_request`；未知插件返回 `not_found`；宿主故障返回 `unavailable`。
5. 端点默认受 `DSH_PLUGIN_ADMIN_TOKEN` 保护（请求头 `x-plugin-admin-token`）；未配置 token 时仅允许回环访问。

**Acceptance Criteria**

1. [安装合法插件] → [200，状态 `active`，工具出现在 `GET /api/harness/plugins`]
2. [`sourcePath` 指向根目录之外] → [`invalid_request`，宿主未收到 install]
3. [宿主不可用时调用 install] → [`unavailable`，不挂起]

### **5.9 配置与可观测性**

**Business Rules**

1. 新增：`DSH_PLUGIN_HOST_CMD`、`DSH_PLUGIN_HOST_ARGS`、`DSH_PLUGIN_ROOT`（默认 `./plugins`）、`DSH_PLUGIN_TOOL_TIMEOUT_MS`（默认 30000）、`DSH_PLUGIN_HOST_START_TIMEOUT_MS`（默认 10000）、`DSH_PLUGIN_ADMIN_TOKEN`（可选）。
2. 未配置 `DSH_PLUGIN_HOST_CMD` 时不启动宿主，插件端点返回 `unavailable`，启动日志 `plugin_host=disabled`。
3. 启动日志新增 `plugin_host=`、`plugin_root=`、`plugins=`（已激活数量）。
4. 关键日志字段：`plugin`、`method`、`rpcId`、`duration_ms`、`outcome`。

**Acceptance Criteria**

1. [不配置宿主命令] → [服务正常启动，内置工具可用，插件端点 `unavailable`]
2. [配置非法参数] → [启动失败并给出变量名]

### **5.10 契约与门禁**

**Business Rules**

1. 新增 HTTP schema：`plugin-status.response.schema.json`、`plugins-list.response.schema.json`；安装请求沿用既有 schema。
2. 新增 fixtures：握手、PRE Hook 拒绝、宿主崩溃、HTTP 安装四组；工具调用成功复用既有 `plugin-host/001-tool-call`。
3. `contracts/v1/plugin-host/*` 不修改既有字段，仅新增 `initializeParams`/`initializeResult` 定义。
4. 门禁：fmt / clippy / test / 契约校验 / openapi 一致性全绿。

**Acceptance Criteria**

1. [`node contracts/tools/validate.mjs`] → [0 警告]
2. [`node contracts/tools/generate-openapi.mjs --check`] → [无差异]

## **6. 数据与状态约束**

| 项 | 约束 |
| --- | --- |
| 插件注册表 | 0.2.2 仅存内存，不落库；重启后由宿主 `plugin.status` 对账恢复 |
| 插件状态 | 只允许 `installed`/`active`/`inactive`/`failed` 四值 |
| 工具命名 | `plugin__{pluginId}__{toolName}`，全局唯一 |
| 提示词 | 内存集合，按 `order` 排序；不入库 |
| 会话事件 | 不新增事件类型，插件行为通过既有 `tool.*` 事件体现 |
| 请求关联 | `id` 单调递增（u64），单连接内唯一 |

## **7. 验收标准（版本级）**

1. [启动带宿主的服务] → [握手成功，`GET /api/harness/plugins` 可见已激活插件与工具]
2. [模型调用插件工具] → [工具结果回填、SSE 事件完整、会话可回放该次调用]
3. [PRE Hook 拒绝] → [工具不执行且错误可诊断]
4. [运行中杀宿主] → [服务存活，插件工具 `unavailable`，内置工具正常；重启后恢复]
5. [停用插件] → [工具立即不可调用，提示词不再注入]
6. [全部门禁] → [fmt / clippy / test / 契约校验全绿，0.2.1 端点行为不变]

## **8. 边界与后续版本**

| 能力 | v0.2.2 | 后续版本 |
| --- | --- | --- |
| 插件宿主 | 单实例、stdio、JVM | 多实例/容器隔离（后续） |
| 工具动态加载 | 支持 | 热重载细粒度控制（后续） |
| Hook | PRE/POST 静态决策 | 审批矩阵与人工介入（0.2.3） |
| 插件事件 | 仅日志 | 会话事件与 SSE 扩展（需契约升版） |
| 插件安全 | 路径限制、体积上限 | 签名校验、沙箱、权限声明（0.2.3+） |
| 鉴权 | 管理端点 token / 回环限制 | 完整鉴权与多租户（0.2.3+） |
| 契约冻结 | `1.0.0-draft.1` + 增量 schema | 录制通过后升 `1.0.0` |

---

## 附：v0.2.2 能力清单

| 序号 | 能力 | 归属 | 状态 |
| --- | --- | --- | --- |
| 1 | 协议与握手 | §5.1 | 已交付 |
| 2 | 生命周期 | §5.2 | 已交付 |
| 3 | 工具桥接 | §5.3 | 已交付 |
| 4 | Hook | §5.4 | 已交付 |
| 5 | 提示词 | §5.5 | 已交付 |
| 6 | 事件消费 | §5.6 | 已交付 |
| 7 | 故障隔离与恢复 | §5.7 | 已交付 |
| 8 | HTTP 管理端点 | §5.8 | 已交付 |
| 9 | 配置与可观测性 | §5.9 | 已交付 |
| 10 | 契约与门禁 | §5.10 | 已交付 |
