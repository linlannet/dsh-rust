# DeepSeek Harness Rust v0.2.2 编码任务清单

> 版本：`v0.2.2` | 基线：v0.2.1 | 架构：既有六层 + 新成员 `dsh-plugin-host` | 契约版本：`1.0.0-draft.1`（增量）
>
> 本清单把 v0.2.2「接入 JVM 插件宿主」转化为可执行条目。
>
> **完成状态图例**：`[ ]` 待办 ｜ `[x]` 已完成
>
> **范围边界（强制）**：新增成员仅 `crates/dsh-plugin-host`；无第三方新依赖（仅 `tokio` 新增 `process`/`io-util` feature）；**审批矩阵、鉴权体系、插件事件入库不在本版**（顺延 0.2.3）；`dsh-domain` 不依赖 axum/tokio/rusqlite；`contracts/v1/plugin-host/*` 既有字段不得修改。

## 版本主题

**从内置工具到可插拔工具**：通过 stdio JSON-RPC 驱动独立 JVM 宿主，插件工具、Hook、提示词零改造接入既有 ReAct 循环。

## 与 0.2.1 的关系

| 版本 | 范围 |
| --- | --- |
| 0.2.1（已交付） | 持久化与回放 + SSE 背压 + 技术债 |
| 0.2.2（本版） | 插件宿主（stdio JSON-RPC，接 Java 宿主） |
| 0.2.3 | 审批与权限矩阵、鉴权与多租户 |

---

## 1. 契约先行（contracts）

> 依赖：无 ｜ 覆盖：spec §5.10 ｜ 状态：已完成

- [x] 新增 `contracts/v1/http/plugin-status.response.schema.json`（`pluginId`、`state`、`version`、`tools`）；验收：与 `plugin-host/lifecycle.pluginStatus` 字段一致
- [x] 新增 `contracts/v1/http/plugins-list.response.schema.json`（`plugins`、`hostAvailable`）；验收：`hostAvailable=false` 时 `plugins` 允许为空数组
- [x] 复核 `plugin-host/{envelope,lifecycle,tools,hooks,events,prompts}` 六个 schema，新增 `initializeParams`/`initializeResult` 定义补齐握手参数；验收：不改既有字段，仅增量 `$defs`
- [x] 新增 4 组 fixtures：握手（`plugin-host/002-handshake`）、PRE Hook 拒绝（`plugin-host/003-hook-deny`）、宿主崩溃（`plugin-host/004-host-crash`）、HTTP 安装（`http/plugins/001-install`）；工具调用成功复用既有 `001-tool-call`；验收：`node contracts/tools/validate.mjs` 0 警告
- [x] `contracts/v1/openapi.yaml` 由路由表重生成（新增插件三端点）；验收：`generate-openapi.mjs --check` 无差异

---

## 2. dsh-types 与 dsh-domain 端口

> 依赖：1 ｜ 覆盖：spec §5.3、§5.4 ｜ 状态：已完成

- [x] `dsh-types` 新增 `PluginId`、`PluginState`（`installed`/`active`/`inactive`/`failed`）、`PluginStatus`；验收：序列化字段与 `lifecycle.pluginStatus` 逐键一致
- [x] `dsh-domain` `Tool` 新增 `call_async` 异步入口（默认 `None`，同步工具零改动）；验收：`cargo tree -p dsh-domain` 仍无 tokio/axum/rusqlite
- [x] `dsh-domain` 新增 `ToolHook`、`HookDecision`（`allow`/`block`/`deny`）、`HookOutcome`；验收：同步签名，含超时相关字段
- [x] 单测：同步工具 `call_async` 为 `None`、异步工具可经 `call_async` 执行；验收：新增 6 个测试（types 2、domain 4）

---

## 3. dsh-plugin-host：传输与 RPC

> 依赖：2 ｜ 覆盖：spec §5.1 ｜ 状态：已完成

- [x] 新增 workspace 成员 `crates/dsh-plugin-host`，依赖 `dsh-domain`/`dsh-types`/`tokio`/`serde_json`；验收：`cargo check -p dsh-plugin-host` 通过
- [x] `transport.rs`：`ReadLine`/`WriteLine` trait + `StdioReader`/`StdioWriter` + `HostProcess`（`Command` program+args、不经 shell、`kill_on_drop`）；验收：含空格/`$HOME`/`;` 的参数原样到达宿主
- [x] `rpc.rs`：四类信封编解码（Request/Response/ErrorResponse/Notification）；验收：与 `envelope.schema.json` 逐字段一致
- [x] `client.rs`：`AtomicU64` 请求 id、`pending` 关联、单写端串行化、超时清理、未知 id 丢弃；验收：并发 8 请求全部返回且不错配
- [x] 逐行读取：半行拼接、单行 >256 KiB 断开并 `invalid_response`；验收：单测覆盖超长行与非法 JSON
- [x] 握手：`initialize` → 校验 `protocolVersion=dsh-plugin-host/1` → `notifications/initialized`；验收：协议版本不符时不发业务方法
- [x] `src/bin/dsh-plugin-host-mock.rs`：最小宿主（`tools/list`/`tools/call`/`hooks/invoke`/`prompts/register`/`shutdown`），支持 `--exit-on-call`、`--ignore-call`；验收：集成测试 spawn 真实子进程 5 组通过

---

## 4. 生命周期

> 依赖：3 ｜ 覆盖：spec §5.2 ｜ 状态：已完成

- [x] `lifecycle.rs`：`install`（清单校验 + `sourcePath` 白名单）→ `activate`（加载类 + `onStart`）→ `deactivate`；验收：状态机只允许合法跳转
- [x] 幂等语义：重复 `activate`/`deactivate` 返回当前状态，不重复执行生命周期回调；验收：调用次数在 MockHost 计数中可见
- [x] 激活/停用后刷新工具与提示词集合；验收：停用后工具立即从 `ToolRegistry` 移除
- [x] 状态对账：宿主重启后 `plugin.status` 重新激活 `active` 插件；验收：重启后状态与重启前一致
- [x] `failed` 只允许通过重新 `install` 恢复；验收：单测覆盖非法跳转

---

## 5. 工具桥接与提示词

> 依赖：4 ｜ 覆盖：spec §5.3、§5.5 ｜ 状态：已完成

- [x] `tool.rs`：`PluginTool` 实现 `Tool` 并覆写 `call_async`，命名 `plugin__{pluginId}__{toolName}`；验收：冲突工具跳过并 `warn`，不阻断其它注册
- [x] 结果映射：`content` 文本块拼接、`isError:true` → 失败、RPC error 按 `data.code` 映射；验收：单测覆盖三种形态
- [x] 超时与并发：`DSH_PLUGIN_TOOL_TIMEOUT_MS`、在途上限 8（`Semaphore`）、迟到响应丢弃；验收：超时返回 `timeout` 且 pending 清理
- [x] `prompts.rs`：`order` 排序 + 注册序稳定 + 单段 32 KiB/总量 128 KiB 截断；验收：单测覆盖排序与截断
- [x] 提示词注入：`dsh-case` 构造 `ModelRequest` 时插入首条 system 消息；验收：会话持久化消息不含 system

---

## 6. Hook 与 dsh-case 接入

> 依赖：5 ｜ 覆盖：spec §5.4 ｜ 状态：已完成

- [x] `hook.rs`：`PluginHook` 实现 `ToolHook`，PRE/POST 分别映射 `hooks/invoke`；验收：`pluginId` 为空时发全局 Hook
- [x] fail-open：Hook 超时（2s）或宿主不可用 → `Allow` + `warn`；验收：单测注入超时实现
- [x] `dsh-case` `execute_tool` 先尝试 `Tool::call_async`：`Some` 直接 `await`，`None` 仍 `spawn_blocking`；验收：0.2.1 工具相关测试不改动即通过
- [x] `deny` 短路：不执行工具，`ToolCallRecord.status=failed`、错误码 `conflict`，观察结果回填；验收：新增集成测试
- [x] 不新增 `RunEvent` 类型；验收：SSE 事件集合与 0.2.1 完全一致

---

## 7. dsh-http 管理端点

> 依赖：6 ｜ 覆盖：spec §5.8 ｜ 状态：已完成

- [x] `AppState` 增加 `plugins: Option<Arc<PluginHostService>>`；`None` 时端点返回 `unavailable`；验收：不配置宿主即可启动
- [x] `POST /api/harness/plugins/install`：复用既有请求 schema，install + activate，返回插件状态；验收：成功后 `GET /api/harness/plugins` 可见
- [x] `GET /api/harness/plugins`：返回 `plugins` 与 `hostAvailable`；宿主不可用时 `hostAvailable=false`；验收：契约测试覆盖
- [x] `POST /api/harness/plugins/{pluginId}/deactivate`：幂等停用；未知插件 `not_found`；验收：重复调用返回 `inactive`
- [x] 鉴权：`DSH_PLUGIN_ADMIN_TOKEN` 校验 `x-plugin-admin-token`，未配置时仅允许回环；验收：非回环无 token 返回 `invalid_request`
- [x] 错误映射：越界 `sourcePath` → `invalid_request`，宿主故障 → `unavailable`；验收：`cargo test -p dsh-http` 通过

---

## 8. runtime 配置与关闭编排

> 依赖：7 ｜ 覆盖：spec §5.7、§5.9 ｜ 状态：已完成

- [x] `Config` 新增 `plugin_host_cmd`、`plugin_host_args`、`plugin_root`、`plugin_tool_timeout_ms`、`plugin_host_start_timeout_ms`、`plugin_admin_token`；验收：非法值报出变量名
- [x] 未配置宿主命令时跳过启动，日志 `plugin_host=disabled`；验收：内置工具与服务全可用
- [x] 启动失败不影响服务：宿主起不来仅 `warn`，插件工具 `unavailable`；验收：故意指向不存在路径仍可启动
- [x] 崩溃退避重启：1s/2s/4s…上限 30s，连续失败 5 次停止；验收：单测用 MockHost 模拟退出
- [x] 关闭编排：停用插件 → `shutdown` → 等待 5s → 强制 kill；验收：日志无残留子进程
- [x] 启动日志新增 `plugin_host=`、`plugin_root=`、`plugins=`；验收：日志不含 token 与插件参数原文

---

## 9. 测试与门禁

> 依赖：全部 ｜ 覆盖：spec §7 ｜ 状态：已完成

- [x] 单测：信封编解码、id 关联、超长行断开、状态机、工具名冲突、提示词排序、Hook fail-open；验收：新增 ≥ 12 个测试
- [x] 集成：spawn MockHost 跑「握手 → tools/list → tools/call → deactivate」；验收：`cargo test -p dsh-plugin-host` 通过
- [x] 集成：杀宿主后用内置工具继续运行 + 重启恢复插件工具；验收：新增测试覆盖
- [x] 契约回归：0.2.1 的 87 个测试全绿，回放与续跑行为不变；验收：`cargo test --workspace --all-features` 通过
- [x] `cargo fmt --all --check` 通过
- [x] `cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过
- [x] 契约校验与 openapi 一致性通过；验收：`validate.mjs` 0 警告、`--check` 无差异

---

## 10. 版本与文档

> 依赖：9 ｜ 状态：已完成

- [x] workspace 版本 `0.2.1` → `0.2.2`；验收：`cargo metadata` 一致，health 返回 `0.2.2`
- [x] 新增 `docs/0.2.2/{spec,design,tasks}.md`、`release-notes-v0.2.2.md`（含英文版）与 `release-v0.2.2-development-notes.md`；验收：tasks 与实际同步
- [x] `CHANGELOG.md` 记录插件宿主增量与接口变更（`Tool` 新增默认方法 `call_async`、`AppState` 增字段）；验收：按 crate 列出
- [x] `README.md`/`README.en.md` 同步能力边界、配置表（6 个新变量）、插件端点与路线图；验收：两版一致
- [x] `AGENTS.md`/`llms.txt` 补充插件宿主约定（协议版本、工具前缀、宿主进程禁用开关、禁止改 `plugin-host` 契约字段）；验收：AI 入口可发现

---

## 附：里程碑与出口

| 里程碑 | 内容 | 出口条件 |
| --- | --- | --- |
| M1 协议 | §1–§3 | MockHost 握手与工具调用测试通过 |
| M2 生命周期与工具 | §4–§5 | 安装→激活→调用→停用全链路通 |
| M3 集成 | §6–§8 | 插件工具出现在 SSE 与会话；关停无残留进程 |
| M4 收口 | §9–§10 | 全部门禁绿，0.2.1 回归通过 |

> 不变更项：SSE 事件名与终态语义、`FakeModel` 默认路径、`read_file` 沙箱规则、事件 12 类定义、回放端点行为。
