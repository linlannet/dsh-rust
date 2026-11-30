# DeepSeek Harness Rust v0.2.2 实现方案文档

> 版本：`v0.2.2` | 状态：**已交付** | 基线：v0.2.1 | 契约：`1.0.0-draft.1`（增量 schema）
>
> 目标：在不改动 HTTP/SSE 既有契约的前提下，把 JVM 插件宿主的工具、Hook、提示词接入 ReAct 循环。

## 一、需求与存量功能关系分析

### 1.1 0.2.1 存量与 0.2.2 增量

| 存量（0.2.1） | 复用方式 | 增量 |
| --- | --- | --- |
| `Tool` 端口 + `ToolRegistry` | 插件工具以 `Tool` 实现注册 | 新增异步工具抽象，避免阻塞线程池等待外部进程 |
| `AgentService` 工具执行分支 | 在执行前后插入 Hook 调用 | 新增 `PluginToolHook` 适配器 |
| `ModelRequest.messages` | 首条插入 system 消息 | 新增提示词聚合器 |
| `RunEvent` / SSE | 行为不变 | 不新增事件类型 |
| `session_event` | 行为不变 | 插件事件不入库 |
| `Config` / 启动日志 | 沿用模式 | 新增 5 个插件相关变量 |
| `dsh-http` 错误映射 | 沿用 | 新增管理端点与 token 校验 |

### 1.2 存量约束

1. 依赖方向不变：`http → case → domain → types`；新 crate 只依赖 `domain`/`types`，不反向依赖 `case`/`http`。
2. `dsh-domain` 仍不得依赖 axum/tokio；异步工具用 `BoxFuture` 表达，不引入 tokio 类型。
3. 不修改 `contracts/v1/plugin-host/*` 既有字段，只新增 HTTP 响应 schema。
4. 0.2.1 的 87 个测试必须保持通过；`Tool` trait 保留，作为同步工具的兼容入口。

## 二、总体设计

### 2.1 分层与成员

新增 workspace 成员 `crates/dsh-plugin-host`：

```
dsh-http ──> dsh-case ──> dsh-domain ──> dsh-types
                 │              ▲
                 └──> dsh-plugin-host ──┘
dsh-infra ──> dsh-domain
apps/dsh-runtime ──> 装配全部
```

| 层 | 模块 | 职责 |
| --- | --- | --- |
| `dsh-types` | `plugin.rs` | `PluginId`、`PluginState`、`PluginStatus` 值对象 |
| `dsh-domain` | `tool.rs` | `Tool` 新增 `call_async` 异步入口（默认 `None`，同步工具零改动） |
| `dsh-domain` | `hook.rs` | `ToolHook` 端口、`HookDecision`、`HookOutcome` |
| `dsh-domain` | `tool_registry.rs` | `ToolRegistry`（由 dsh-case 上移，内部 `Mutex`，支持运行期注册/注销） |
| `dsh-domain` | `prompt.rs` | `PromptSource` 端口：提供可选 system 提示词 |
| `dsh-plugin-host` | `transport.rs` | `HostTransport` trait + `StdioTransport` |
| `dsh-plugin-host` | `rpc.rs` | JSON-RPC 信封编解码、`id` 关联、错误映射 |
| `dsh-plugin-host` | `client.rs` | `PluginHostClient`：握手、超时、重启退避 |
| `dsh-plugin-host` | `lifecycle.rs` | 安装/激活/停用/状态状态机 |
| `dsh-plugin-host` | `tool.rs` | `PluginTool`（实现 `Tool` 并覆写 `call_async`）与 `tools/list` 缓存 |
| `dsh-plugin-host` | `hook.rs` | `PluginHook`（实现 `ToolHook`，fail-open） |
| `dsh-plugin-host` | `prompts.rs` | 提示词集合与拼接 |
| `dsh-case` | `runner.rs` | 工具执行改为「async 优先、sync 走 `spawn_blocking`」，前后插 Hook |
| `dsh-http` | `router.rs` | 4 个插件管理端点 + token 校验 |
| `apps/dsh-runtime` | `main.rs` | 配置解析、宿主启动/关闭编排 |

### 2.2 关键接口

```rust
// dsh-domain/src/tool.rs
pub trait Tool: Send + Sync {
    fn descriptor(&self) -> ToolDescriptor;
    fn call(&self, arguments: JsonValue) -> Result<JsonValue, Error>;

    /// 返回 `None` 表示只支持同步 `call`，调用方走 `spawn_blocking`；
    /// 返回 `Some` 时调用方直接 await。
    fn call_async<'a>(
        &'a self,
        arguments: JsonValue,
    ) -> Option<BoxFuture<'a, Result<JsonValue, Error>>> {
        None
    }
}

// dsh-domain/src/hook.rs
pub enum HookDecision {
    Allow,
    Block { reason: String },
    Deny { reason: String },
}

pub struct HookOutcome {
    pub decision: HookDecision,
    pub duration: Duration,
}

/// 工具执行前后的裁决端口；同步签名，实现方在内部完成桥接。
pub trait ToolHook: Send + Sync {
    fn before(&self, tool: &str, arguments: &JsonValue) -> HookOutcome;
    fn after(&self, tool: &str, result: &Result<JsonValue, Error>) -> HookOutcome;
}
```

```rust
// dsh-plugin-host/src/client.rs
pub struct PluginHostClient { /* tx: mpsc::Sender<Frame>, pending: Mutex<HashMap<u64, oneshot::Sender<Frame>>>, ... */ }

impl PluginHostClient {
    pub async fn start(config: HostConfig) -> Result<Self, Error>;
    pub async fn initialize(&self) -> Result<Capabilities, Error>;
    pub async fn call(&self, method: &str, params: JsonValue, timeout: Duration) -> Result<JsonValue, Error>;
    pub async fn shutdown(&mut self) -> Result<(), Error>;
    pub fn is_alive(&self) -> bool;
}
```

```rust
// dsh-plugin-host/src/lifecycle.rs
pub struct PluginHostService { /* client, tools: Arc<ToolRegistry>, prompts, states */ }

impl PluginHostService {
    pub async fn install(&self, request: InstallRequest) -> Result<PluginStatus, Error>;
    pub async fn activate(&self, id: &PluginId) -> Result<PluginStatus, Error>;
    pub async fn deactivate(&self, id: &PluginId) -> Result<PluginStatus, Error>;
    pub fn list(&self) -> Vec<PluginStatus>;
    pub async fn shutdown(&self);
}
```

### 2.3 协议时序

```
Runtime                        Host
  │ spawn(cmd,args)              │
  │──── initialize ─────────────>│
  │<─── result(capabilities) ────│
  │──── notifications/initialized│
  │──── plugin.status ──────────>│
  │<─── plugins[] ───────────────│
  │──── tools/list ─────────────>│
  │<─── tools[] ─────────────────│
  │──── prompts/register ──────->│ (宿主主动通知亦可)
  │                              │
  │  [run] hooks/invoke(PRE) ───>│
  │  [run] tools/call ──────────>│
  │  [run] hooks/invoke(POST) ──>│
  │                              │
  │──── shutdown ───────────────>│
```

读取侧独立任务：`BufReader::read_line` 逐行解码 → 有 `id` 则按 `pending` 投递，无 `id` 视为通知（`events/publish` 等）记日志。

### 2.4 工具桥接与注册

| 环节 | 设计 |
| --- | --- |
| 命名 | `plugin__{pluginId}__{toolName}`；冲突跳过并 `warn` |
| 描述 | 直接映射 `common/tool.schema.json` 的 `name`/`description`/`inputSchema` |
| 调用 | `tools/call {name: 原始工具名, arguments}`；`content` 数组拼接文本块为字符串 |
| 失败 | `isError:true` → `Error{code: conflict|internal, message: 文本}`；RPC error → 按 `data.code` 映射 |
| 超时 | `tokio::time::timeout(DSH_PLUGIN_TOOL_TIMEOUT_MS)`，超时后不重试、丢弃迟到响应 |
| 并发 | 单宿主在途上限 8（`Semaphore`），排队等待计入超时 |
| 刷新 | 激活/停用/宿主重启后全量重算 `tools/list`，与注册表做差集更新 |

`ToolRegistry` 存储保持 `Arc<dyn Tool>` 不变；执行时先尝试 `call_async`：返回 `Some` 直接 await，返回 `None` 走 `spawn_blocking` 执行同步 `call`。

### 2.5 生命周期状态机

```
        install            activate            deactivate
 (none) ────────> installed ────────> active ────────────> inactive
                     │                  │  ▲                    │
                     │                  │  └── activate ────────┘
                     └──── 失败 ────────┴──> failed ── install ──> installed
```

- 幂等：重复 `activate` 返回当前状态；重复 `deactivate` 返回 `inactive`。
- `failed` 只能通过重新 `install` 恢复。
- 宿主重启后：`plugin.status` 对账，`active` 的插件重新 `activate` 并刷新工具。

### 2.6 Hook 与提示词

- Hook 调用点：`AgentService` 执行工具前 `before`、执行后 `after`；`block`/`deny` 时以 `ToolCallStatus::Failed` + `conflict` 回填，不执行工具。
- fail-open：Hook 超时（默认 2s）或宿主不可用 → `Allow` + `warn`，运行不中断。
- 提示词：`PromptSet` 内存集合，`merge()` 按 `order`、注册序拼接，作为 `ModelRequest.messages[0]`（system）插入；不改持久化消息。

### 2.7 HTTP 端点与 DTO

| 方法 | 路径 | 请求 | 响应 |
| --- | --- | --- | --- |
| POST | `/api/harness/plugins/install` | `plugin-install.request.schema.json`（既有） | `plugin-status.response` |
| GET | `/api/harness/plugins` | 无 | `plugins-list.response`（含 `hostAvailable`） |
| POST | `/api/harness/plugins/{pluginId}/deactivate` | 无 | `plugin-status.response` |

鉴权：配置 `DSH_PLUGIN_ADMIN_TOKEN` 时校验 `x-plugin-admin-token`，失败 `401`（新增错误码 `unauthorized` 顺延 0.2.3，本版返回 `invalid_request` 避免扩错误码）；未配置 token 时仅允许回环地址访问。

### 2.8 配置

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `DSH_PLUGIN_HOST_CMD` | 空（禁用） | 宿主可执行路径 |
| `DSH_PLUGIN_HOST_ARGS` | 空 | 空白分隔的参数，按数组传递 |
| `DSH_PLUGIN_ROOT` | `./plugins` | 安装路径白名单根 |
| `DSH_PLUGIN_TOOL_TIMEOUT_MS` | `30000` | 工具调用超时 |
| `DSH_PLUGIN_HOST_START_TIMEOUT_MS` | `10000` | 握手超时 |
| `DSH_PLUGIN_ADMIN_TOKEN` | 空 | 管理端点 token |

### 2.9 契约映射

| 契约 | 实现 |
| --- | --- |
| `v1/plugin-host/envelope.schema.json` | `plugin-host/src/rpc.rs` 编解码 |
| `v1/plugin-host/lifecycle.schema.json` | `lifecycle.rs` 参数/状态 |
| `v1/plugin-host/tools.schema.json` | `tool.rs` 参数/结果 |
| `v1/plugin-host/hooks.schema.json` | `hook.rs` |
| `v1/plugin-host/prompts.schema.json` | `prompts.rs` |
| `v1/plugin-manifest/plugin-yaml.schema.json` | 安装时清单校验（`id`/`name`/`version` 必填） |
| `v1/http/plugin-install.request.schema.json` | 安装端点请求体 |

## 三、模块级详细设计

### 3.1 dsh-types

- `PluginId`（沿用 `Id` 约束）、`PluginState`（四值枚举 + `as_str`）、`PluginStatus { plugin_id, state, version, tools: u32 }`（`tools` 为工具数量，与 `lifecycle.pluginStatus` 一致）。
- 新增错误码 `plugin_host_unavailable`？——本版复用 `unavailable`/`invalid_response`，不扩错误码，避免契约抖动。

### 3.2 dsh-domain

- `Tool::call_async`：默认返回 `None`，同步工具零改动；`PluginTool` 覆写为 `BoxFuture`。`ToolHook` 与 `HookDecision` 同步签名，由 case 层 `spawn_blocking` 桥接。
- `ToolHook`、`HookDecision`、`HookOutcome`；同步签名，case 层用 `spawn_blocking` 调用（沿用 0.2.1 `block_on_store` 模式）。
- `ToolRegistry` 由 dsh-case 上移到 dsh-domain（原 dsh-case 的 `tool_registry.rs` 删除并改为 re-export）：内部改 `std::sync::Mutex<BTreeMap<String, Arc<dyn Tool>>>`，所有方法取 `&self`，新增 `unregister(&self, name) -> bool`，供宿主生命周期运行期增删工具。
- 新增 `PromptSource` 端口（`fn system_prompt(&self) -> Option<String>`）：case 层以 `Option<Arc<dyn PromptSource>>` 注入，运行期可选插入 system 消息。

### 3.3 dsh-case

- `execute_tool` 先调用 `Tool::call_async`：`Some` 直接 `await`，`None` 仍 `spawn_blocking` 执行 `call`。
- 执行前后调用 `ToolHook`；`deny` 短路并生成失败 `ToolCallRecord`。
- `ModelRequest` 构造时调用 `PromptSet::merge()` 注入 system 消息；`PromptSet` 以 `Arc<dyn PromptSource>` 注入，默认空实现。
- 不新增 `RunEvent` 类型，Hook 阻断走既有 `tool_call(failed)` + 工具消息。

### 3.4 dsh-http

- `AppState` 增加 `plugins: Option<Arc<PluginHostService>>`；端点在其为 `None` 时返回 `unavailable`。
- 新增 DTO：`PluginStatusDto`、`PluginsListDto`（`hostAvailable`）。
- 新增契约 schema 与 openapi 路由，重跑 `generate-openapi.mjs`。

### 3.5 dsh-plugin-host

- `StdioTransport`：`tokio::process::Command` 启动；`stdin` 写端由单任务串行化；`stdout` 读取任务处理半行、超长行（>256 KiB 断开）。
- `PluginHostClient`：`AtomicU64` 请求 id；`pending: Mutex<HashMap<u64, oneshot::Sender<Frame>>>`；超时后清理 pending 并丢弃迟到响应；`child.wait()` 监听退出并触发重启。
- 状态判定：工具/生命周期调用前经 `PluginHostClient::is_alive()` 快速判定；`watch::Receiver<HostState>` 广播留待 P6 端点轮询需要时落地。
- `MockHost`：`src/bin/dsh-plugin-host-mock.rs`，用 Rust 实现最小宿主（读一行、按方法返回固定结果），供集成测试 spawn 真实子进程。

**实现记录（P3）**

- 拆分为 `ReadLine` / `WriteLine` 两个 trait，`StdioReader`/`StdioWriter` 为首个实现；`HostProcess` 负责 `Command` 启动（`kill_on_drop`）、`stderr` 转日志。
- 读任务在 EOF 时把 `alive` 置 false 并清空 `pending`，在途请求以 `unavailable` 结束；未知 `id` 的响应只记 `warn`。
- 超时后从 `pending` 移除并丢弃迟到响应，客户端仍可继续调用；已用 MockHost 的 `--ignore-call` 验证。
- MockHost 支持 `--exit-on-call` / `--ignore-call`（也可用同名环境变量），分别模拟崩溃与静默；`initialize` 回显参数用于验证「不经 shell、不拆词」。

**实现记录（P4）**

- `ToolRegistry` 上移至 `dsh-domain`（见 §3.2），内部 `Mutex` 化使 `register`/`unregister` 取 `&self`，生命周期可运行期增删工具；`dsh-case` 删除原文件并 re-export，`let mut registry` 调用点同步修正（clippy `unused_mut`）。
- 新增 `prompt.rs` 的 `PromptSource` 端口；`dsh-case::runner::AgentService` 增加 `with_prompt_source` 构造器，运行循环首条插入 system 消息但**不写入持久化会话消息**（单测 `plugin_system_prompt_is_injected_but_not_persisted` 验证）。
- `client.rs`：新增通知 mpsc 转发——读任务把无 `id` 的 `Incoming::Notification` 经 `notif_tx` 推入有界队列（容量 64），`PluginHostService` 侧消费者订阅 `client.notifications()`（`Receiver` 仅可取一次），处理 `prompts/register` 等通知。
- `tool.rs`：`PluginTool` 覆写 `call_async`，持 `Semaphore` 在途上限，调用 `tools/call` 后 `map_call_result` 拼接 `content` 文本块；`isError:true` 映射为 `Conflict`，缺 `content` 映射为 `InvalidResponse`。工具名前缀 `plugin__{pluginId}__{toolName}`，注册时若与已有工具同名则跳过并 `warn`。
- `prompts.rs`：`PromptSet` 按 `(order, 注册序 seq)` 排序、`"\n\n"` 拼接；单段 32 KiB、总量 128 KiB 于字符边界截断（用 `char_indices` 手动求下取整边界，兼容 MSRV 1.85）并 `warn`；实现 `PromptSource`。
- `lifecycle.rs`：`PluginHostService` 持 `client`/`registry`/`prompts`/`states` 与 `Semaphore`；`install` 做 `sourcePath` 白名单（canonicalize 后必须以插件根为前缀，越界返回 `InvalidRequest` 且不调用宿主）。纯函数状态机 `activate_action`/`deactivate_action`：`activate` 从 `Installed`/`Inactive` 调用宿主、`Active` 幂等、`None`→`NotFound`、`Failed`→`InvalidRequest`；`deactivate` 从 `Active` 调用宿主、`Inactive`/`Installed` 幂等。宿主调用失败标记 `failed`。`activate`/`deactivate`/`refresh_tools` 后刷新注册表（停用即移除工具）。
- 重启对账：`reconnect_with` 启动新宿主进程、替换 client、重启通知消费者后调用 `reconcile`——以 `plugin.status` 为准，对 `active` 插件重注册工具，其余注销。
- `MockHost` 增强：新增 `--state-file <path>` 持久化插件状态以支撑重启对账；`plugin.install/activate/deactivate` 维护状态文件；`plugin.status` 返回插件列表（含 `tools` 计数）；`tools/list` 支持 `params.pluginId` 过滤；`plugin.activate` 成功后额外推送一条 `prompts/register` 通知；`initialize` 能力声明扩展为 `tools/hooks/prompts/lifecycle`。
- 测试：`tool.rs` 5 单测、`prompts.rs` 5 单测、`lifecycle.rs` 5 单测（状态机 + 路径校验 + `parse_prompt_register`）；`dsh-case` 新增 1 单测；新增 `tests/lifecycle.rs` 4 集成用例（全链路调用、越界拒绝、未知激活 `NotFound`、`reconnect_with` 重启对账恢复工具与提示词）。

**实现记录（P5）**

- 新增 `hook.rs`：`PluginHook` 实现 `ToolHook`。因端口为同步签名而客户端为异步，内部用 `Handle::block_on`（构造时捕获 `Handle::current()`）在阻塞线程上桥接 `hooks/invoke`；外层再包 `tokio::time::timeout` 约束锁获取与 RPC。`plugin_id=None` 时不带 `pluginId` 参数，即全局 Hook。`map_invoke_result` 解析 `decision`/`reason`，缺失或未知一律 `Allow`。
- fail-open：`hooks/invoke` 超时（默认 `DEFAULT_HOOK_TIMEOUT=2s`）、RPC 错误、宿主不可用均记 `warn` 并返回 `Allow`，不中断运行；POST 仅通知，不改变执行结果。
- `PluginHostService` 新增 `client()` 访问器，供 `PluginHook` 共享底层客户端句柄。
- `dsh-case::runner`：`execute_tool` 重构为「PRE 裁决 → 执行 → POST 通知」。执行体 `execute_inner` 先尝试 `Tool::call_async`（命中直接 `await` 并施加超时），未命中回退 `spawn_blocking(call)`，0.2.1 同步工具路径与测试不变。`block`/`deny` 短路为 `ErrorCode::Conflict`（带回 Hook 原因），不执行工具、不调用 POST；经既有失败分支回填 `ToolCallRecord.status=failed` + 工具消息，不新增 `RunEvent`。`AgentService` 新增 `with_tool_hook`；`run_hook_before/after` 用 `spawn_blocking` 调用同步 Hook（使 `block_on` 合法），Hook 任务自身失败也 fail-open。
- `dsh-http`：新增 `dsh-plugin-host` 依赖（顶层，无环）。`AppState` 增 `plugins: Option<Arc<PluginHostService>>` 与 `plugin_admin_token`，`with_plugins` 一并配置。纠正 `routes` 常量以对齐 openapi：`PLUGIN_ACTIVATE`/`PLUGIN_STATUS`（未用占位）→ `PLUGIN_LIST`（`GET /api/harness/plugins`）与 `PLUGIN_DEACTIVATE`（`POST /api/harness/plugins/{plugin_id}/deactivate`）。新增 DTO `PluginInstallRequest`（反序列化，`pluginId` 经 `PluginId` 校验）与 `PluginsListResponse`；插件状态直接复用 `dsh_types::PluginStatus` 序列化。
- 端点语义：install = `install` + `activate`；deactivate 幂等、未知插件 `not_found`；鉴权在宿主检查之前——配置 token 时校验 `x-plugin-admin-token`，未配置时凭 `ConnectInfo<SocketAddr>` 判定回环，失败均返回 `invalid_request`（本版不扩 `unauthorized`）。**解释性决定**：`GET list` 在 `plugins=None` 时按 openapi 返回 `200 + hostAvailable=false + 空列表`（而非 503），install/deactivate 在 `None` 时返回 `unavailable`。`serve` 改 `into_make_service_with_connect_info::<SocketAddr>()` 以提供对端地址。
- `MockHost` 新增 `--ignore-hook`/`DSH_MOCK_IGNORE_HOOK`：`hooks/invoke` 不回包，用于 Hook 超时 fail-open 集成测试。
- 测试：`hook.rs` 2 单元（`map_invoke_result`）+ `tests/hook.rs` 3 集成（默认 allow + after、deny 阻断、`--ignore-hook` 超时 fail-open，均 multi_thread + `spawn_blocking` 调用）；`dsh-case` 新增 2 单测（deny 短路不执行工具且错误码 `conflict`、allow 执行并调用 after）；`dsh-http` 新增 `tests/http_plugins.rs` 7 用例（install→list→deactivate 全链路并断言共享注册表工具增删、`001-install` fixture 回放、越界 `invalid_request`、未知 `not_found`、token 鉴权、回环判定、未启用宿主 unavailable）。宿主 bin 经 `current_exe` 定位同 target 目录的 `dsh-plugin-host-mock`；临时插件根目录用原子计数器保证并发唯一。

**实现记录（P6）**

- `Config` 新增 6 个插件变量：`DSH_PLUGIN_HOST_CMD`（空即禁用）、`DSH_PLUGIN_HOST_ARGS`（空白分隔，按数组传递不经 shell）、`DSH_PLUGIN_ROOT`（默认 `./plugins`）、`DSH_PLUGIN_TOOL_TIMEOUT_MS`（默认 30000，须 >0）、`DSH_PLUGIN_HOST_START_TIMEOUT_MS`（默认 10000，须 >0）、`DSH_PLUGIN_ADMIN_TOKEN`（可选，空白视为未配置）。非法值错误信息直接带变量名；新增 `plugin_host_enabled()`/`plugin_host_label()`。
- 新增 `supervisor.rs`：`BackoffPolicy`（`initial×2^attempt` 封顶 `max`，默认 1s/2s/4s/8s/16s→30s；连续失败 5 次放弃）与 `PluginHostSupervisor`。监督器每 `poll`（默认 1s）检查 `is_alive()`，退出后按退避调用 `reconnect_with`（内部完成握手、通知消费重启与 `plugin.status` 对账），成功计数、失败累计，达上限置 `stopped` 并停止；`shutdown()` 中止监控任务。
- `PluginHostClient` 拆出 `force_kill()`（置不可用、停读任务、强制结束子进程），`shutdown()` 复用。`PluginHostService::shutdown_gracefully(grace)`：先停用全部 `active` 插件 → 中止通知消费 → `timeout(grace, shutdown())`，超时则 `force_kill`。
- `dsh-runtime` 编排：注册表先建（内置工具）→ 可选启动宿主（`PluginHostService::start`）→ 启动监督器 → 用 `with_prompt_source`/`with_tool_hook` 装配 `AgentService` → `AppState::with_plugins`。**启动失败只 `warn` 并继续**（`plugin_host=start_failed`），插件工具走 `unavailable`；未配置命令时 `plugin_host=disabled`。启动日志新增 `plugin_host=`、`plugin_root=`、`plugins=`（插件数），不含 token 与宿主参数原文。关闭顺序：停监督器 → `shutdown_gracefully(5s)`（停用 → shutdown → 超时强杀）→ 在途 run 排空。
- 测试：`supervisor.rs` 2 单测（退避序列与上限、放弃阈值）+ `tests/supervisor.rs` 2 集成（`--exit-on-call` 触发宿主退出后重启成功；指向不存在路径时连续失败后进入 `stopped`）。

**修订（发布后）**

- `validate_source_path` 判定顺序调整：根目录存在性 → 源路径 `canonicalize` 成功则按真实路径比对 → 失败且为 `NotFound` 时退回词法判定（`current_dir` + 组件规范化）。目的：越界但**不存在**的路径不再被误报为 "does not exist"，而是返回 "plugin source path is outside plugin root"；其余 I/O 错误返回 "plugin source path cannot be resolved"。两处均仍为 `invalid_request`，且判定发生在调用宿主之前，不改变安全边界。
- 单测 `source_path_must_live_inside_plugin_root` 补充断言：越界、缺失、越界且缺失、相对路径 `../` 逃逸四种情形的错误信息。

### 3.6 apps/dsh-runtime

- 启动顺序：配置 → 存储 → 宿主（可选）→ 注册表 → 路由。
- 关闭顺序：停用插件 → `shutdown` 通知 → 等待退出（5s）→ 强制 kill。
- 启动日志新增 `plugin_host=enabled|disabled`、`plugin_root=`、`plugins=`。

## 四、技术选型与约束

### 4.1 新增依赖

| 依赖 | 范围 | 理由 |
| --- | --- | --- |
| 无第三方新依赖 | — | JSON-RPC 信封手写编解码，避免为 4 类消息引入框架 |
| `tokio`（`process`、`io-util`、`io-std` feature） | workspace 既有依赖，新增 feature | 子进程管理、逐行读取；`io-std` 仅 MockHost 使用 |
| `dsh-plugin-host` | 新 workspace 成员 | 隔离传输与进程生命周期，避免 `dsh-infra` 继续膨胀 |

### 4.2 版本与 feature

- 不改 MSRV（1.85）；`dsh-plugin-host` 默认编译，不设 feature，保证 CI 覆盖。
- 宿主可执行文件由部署方提供，仓库只提供 `MockHost` 用于测试。

### 4.3 与既有约束的冲突与处理

| 冲突 | 处理 |
| --- | --- |
| `Tool::call` 同步 vs RPC 异步 | `Tool::call_async` 默认 `None`，插件工具覆写；同步工具路径与 0.2.1 完全一致 |
| `dsh-domain` 不能依赖 tokio | 异步用 `BoxFuture`，超时/进程能力留在 `dsh-plugin-host`/`dsh-case` |
| 插件事件若进 SSE 会扩契约 | 0.2.2 只记日志，留待契约升版 |
| 宿主崩溃会拖垮工具 | 状态广播 + `unavailable` 快速失败 + 退避重启 |
| 管理端点带来攻击面 | token 或回环限制；`sourcePath` 规范化前缀校验 |

## 五、测试策略

| 层次 | 用例 |
| --- | --- |
| 单元 | 信封编解码（请求/响应/错误/通知）、`id` 关联不串包、超长行断开、状态机非法跳转、工具名冲突、提示词排序与截断、Hook fail-open |
| 集成 | spawn `MockHost`：握手 → `tools/list` → `tools/call` → 停用；杀宿主后 `unavailable` 与重启恢复；`sourcePath` 越界拒绝 |
| HTTP | install / list / deactivate 的成功与错误映射；未配置宿主时 `unavailable` |
| 回归 | 0.2.1 的 87 个测试全绿；回放与续跑行为不变 |
| 契约 | `validate.mjs`、`generate-openapi.mjs --check`；新增 4 组 fixtures |

## 六、风险与回滚

| 风险 | 影响 | 缓解 |
| --- | --- | --- |
| `call_async` 分流引入工具执行回归 | 0.2.1 工具行为变化 | 默认 `None` 保持同步路径与既有测试不变 |
| 宿主进程挂起导致请求堆积 | 运行卡住 | 单调用超时 + 在途上限 + 迟到响应丢弃 |
| 插件工具名冲突 | 覆盖内置工具 | 强制前缀 + 冲突跳过 + `warn` |
| Hook 误阻断 | 运行失败 | 默认 fail-open，`deny` 需显式返回 |
| 子进程测试平台差异 | CI 不稳定 | 用仓库内 `MockHost`，不依赖 JVM |
| 管理端点被滥用 | 任意路径安装 | 默认禁用宿主 + token/回环 + 路径白名单 |

**回滚**：不配置 `DSH_PLUGIN_HOST_CMD` 即完全停用插件能力，`GET /api/harness/plugins` 返回 `hostAvailable=false`，其余能力与 0.2.1 一致；代码级可移除 `dsh-plugin-host` 成员与 `AppState.plugins`。

## 七、实施计划

| 阶段 | 内容 | 出口 |
| --- | --- | --- |
| P1 | 契约增量（2 个 HTTP schema、4 组 fixtures、openapi） | `validate.mjs` / `--check` 通过 |
| P2 | `dsh-types` + `dsh-domain`（`PluginStatus`/`call_async`/`ToolHook`） | `dsh-domain` 依赖树不变，既有测试通过 |
| P3 | `dsh-plugin-host` 传输与 RPC（含 `MockHost`） | 单测覆盖编解码、超时、关联、崩溃 |
| P4 | 生命周期 + 工具桥 + 提示词 | 集成测试跑通握手→调用→停用→重启 |
| P5 | Hook + `dsh-case` 接入 + HTTP 端点 | 端到端插件工具出现在 SSE 与会话 |
| P6 | runtime 配置、关闭编排、文档与版本 | 全部门禁绿，0.2.1 回归通过 |
