# DeepSeek Harness Rust 参考源 0.3.0-rc.4 内核对齐设计

> 基线：`dsh-v0.2.3-alpha.4`（da0d984253）→ `dsh-v0.3.0-rc.4`（9e7a095561），1193 提交 / 899 非合并提交，8676 文件（+266135/−175006）。
> 参考工程 `linlants/deepseek-harness` 已于 2026-12-23 快进同步；同轮 dsh-java 采纳 4 项（fork 存储截点、问答超时、PTC disableNodeApi、progress-updates），dsh-rust 因能力面差异采纳 2 项。

## 1. 适用性判定

- 提交类型分布：fix 289 / feat 153 / test 100 / docs 98 / refactor 92 / chore 32 / perf 20 / ci 20 / release 8。
- 变更热点：`.agents/notes` 归档/文档、`apps/web/tests`、`packages/computer-use/*`、`packages/experimental/inspector`、`client-ui-*`、`app-cast`、`frame-forwarding`、`session-controller`、`device-hub`、`deepseek-chat-import`、`liveshare`。
- dsh-rust 能力面：HTTP/SSE 服务 + ReAct 最小闭环（工具：`ask_user_question`/`echo`/`clock`/`read_file`）+ 审批/提问挂起 + 可插拔存储 + 插件宿主（JSON-RPC stdio）+ `/api/harness/**` 桌面兼容面 + 模型运行时设置 + 连接器账号。
- 结论：可对齐的行为级净增量为**提问超时语义**与**进度更新提示段**两项；其余（fork、PTC、chat preset、bash、fs_search、MCP、pi-ai、im、exec-host 等）在 dsh-rust 无对应实现或不在内核范围，记入 `spec.md` §3/§4。

## 2. R1 阻塞式提问超时设计

### 2.1 现状与差异

- 现状：`runner::ask_user_question` 以 `tokio::time::timeout(timeout, receiver)` 等待回答；到期先 `resolve_question(Skip{question timed out})`，再返回**成功**工具结果 `{submitted:false, skipped:true, reason:"question timed out"}`；无剩余时长观察与 hold 能力。
- 上游 0.3.0-rc.2：
  - 阻塞 `ask({ timeoutMs })` 到期即使回答器忽略取消也以 `ASK_TIMED_OUT` 失败；问题立即终态并拒绝迟到回答；
  - 超时必须是 1..2147483647 的正整数，否则 `BAD_TIMEOUT`；
  - 所有者可 `watchTimeout` 观察剩余/持有状态、`holdTimeout` 永久取消超时。

### 2.2 模块设计

**dsh-types（`question.rs`）**
- 新增 `QuestionTimeoutView { remainingMs: Option<u64>, held: bool }`（`camelCase` 序列化），从 `lib.rs` 导出。仅作为领域视图，未接入 HTTP DTO/OpenAPI，避免改动已冻结契约。

**dsh-case（`run_registry.rs`）**
- 常量 `MAX_QUESTION_TIMEOUT_MS = 2_147_483_647`；工具函数 `validate_question_timeout(Duration) -> Result<u64, Error>`：`0` 或超过上限（含非整毫秒由 `as_millis` 截断后为 0）返回 `Error(ErrorCode::InvalidRequest, "BAD_TIMEOUT: timeout must fit a positive platform timer")`。
- `RunRegistry` 新增字段 `question_timeouts: Mutex<HashMap<String, QuestionTimeoutEntry>>`，条目保存 `deadline: Instant`、`timeout_ms: u64`、`held: bool`。
- 新方法：
  - `suspend_question_with_timeout(run_id, ticket, timeout_ms)`：先调用既有 `suspend_question` 挂起，再写入超时条目；
  - `question_timeout(question_id) -> Option<QuestionTimeoutView>`：未 hold 返回 `deadline.saturating_duration_since(now)` 毫秒；hold 后 `remaining_ms=None, held=true`；未知/已决返回 `None`；
  - `question_timeout_ms(question_id) -> Option<u64>`；
  - `question_timeout_held(question_id) -> bool`；
  - `hold_question_timeout(question_id) -> bool`：仅对存在条目生效（已决/未知返回 `false`）。
- 清理路径：`resolve_question` 在结算问题单后移除条目；`skip_all_questions` 随跳过移除；`RunRegistration::drop` 清理待回答问题单时同步移除条目。

**dsh-case（`runner.rs`）**
- `ask_user_question` 入口先 `validate_question_timeout(timeout)`，失败直接返回 `ToolOutcome::Done(Err(BAD_TIMEOUT ...))`（不挂起、不发 `QuestionAsked`）。
- 挂起改用 `suspend_question_with_timeout`；等待循环按 `question_timeout_held` 分支：
  - 已 hold：`select!` 仅等待取消信号与回答接收端；
  - 未 hold：`select!` 等待取消信号、回答接收端、`sleep_until(deadline)`；到期时若刚被 hold 则继续循环，否则 `resolve_question(Skip{question timed out})` 并返回 `ToolOutcome::Done(Err(Error::new(ErrorCode::Timeout, "ASK_TIMED_OUT: user question timed out before the user answered")))`。
- 既有回答/跳过/通道关闭/取消分支与工具结果结构保持不变。工具失败在 runner 外层统一记录为 `ToolCallStatus::Failed`、写入 `TOOL_COMPLETED`（`isError:true`）并把 `tool error: <message>` 回填模型，后续步骤继续，运行以 `Completed` 结束。

### 2.3 状态与时序

```text
runner.ask_user_question
  ├─ validate_question_timeout ──(非法)──► ToolOutcome::Done(Err(BAD_TIMEOUT))
  ├─ suspend_question_with_timeout ─► 写入 questions + question_timeouts{deadline, timeout_ms, held=false}
  ├─ emit QuestionAsked
  ├─ 等待循环
  │    ├─ 收到 Answer/Skip/closed ─► 既有成功结果（resolve 侧已清理超时条目）
  │    ├─ 取消信号 ─► Skip(run cancelled) + ToolOutcome::Cancelled
  │    └─ deadline 到达且未 hold ─► resolve_question(Skip) + Err(Timeout, "ASK_TIMED_OUT: ...")
  └─ hold_question_timeout(owner) ─► held=true；runner 改为无限等待直至回答/取消
```

### 2.4 错误映射

| 场景 | ErrorCode | 消息 | 备注 |
| --- | --- | --- | --- |
| 时长非法 | `invalid_request` | `BAD_TIMEOUT: timeout must fit a positive platform timer` | 工具失败结果，不挂起 |
| 到期未回答 | `timeout` | `ASK_TIMED_OUT: user question timed out before the user answered` | 工具失败结果，运行继续 |
| 超时后迟到回答 | `conflict` | `question already resolved: <id>` | 沿用既有重复决策语义 |
| 未知问题 | `not_found` | `question not found: <id>` | 既有 |

> 说明：契约 `errorCode` 枚举在 0.2.3 已冻结并约定「只允许追加」；本轮不追加新枚举，以既有 `timeout`/`invalid_request` 承载，语义码写入消息前缀，避免契约版本变更。

## 3. R2 进度更新提示段设计

**dsh-plugin-host（`prompts.rs`）**
- 新增常量 `PROGRESS_UPDATES_SECTION = "behavior:progress-updates"`、`PROGRESS_UPDATES_ORDER = 1`、`PROGRESS_UPDATES_TEXT`（与上游英文原文一致）。
- `PromptSet::with_builtin_defaults()`：`new()` 后注册宿主全局段落（`plugin_id: None`、名称/order/文本如上）。
- `PromptSet::remove_section(name) -> usize`：按名称移除段落（内置与插件均适用），返回移除数。
- 合并仍走既有 `(order, seq)` 排序与单段/总量截断；人设段落注册为 order 0 时天然位于进度更新之前。

**apps/dsh-runtime（`main.rs`）**
- 启动时创建 `prompts = Arc::new(PromptSet::with_builtin_defaults())`：
  - 传给 `start_plugin_host(..., prompts.clone())` → `PluginHostService::start(..., prompts, ...)`（不再内部新建空集合）；
  - 传给 `AgentService::with_prompt_source(prompts)`，未配置插件宿主时也注入内置段落；插件 Hook 仍仅在插件宿主可用时挂载。

## 4. 兼容性与约束

- 契约：不修改 `contracts/v1` 任何 schema/fixture/OpenAPI；无新增 HTTP 端点与 DTO 字段；SSE 事件名与顺序不变；桌面侧 `answer/skip` 行为不变。
- 依赖：无新增 Cargo 依赖；标准库 `std::time::{Duration, Instant}` 与既有 tokio 能力即可。
- 分层：`dsh-types` 仅值对象；`dsh-case` 依赖 `dsh-types`/`dsh-domain`；`dsh-plugin-host` 依赖 `dsh-domain`/`dsh-types`；`dsh-runtime` 负责装配，均未越层。
- 版本：产品版本按 2026-12-23 六仓联动决策由 0.2.3 升至 0.3.0，契约保持 1.0.0；`docs/0.3.0/` 承载参考源对齐设计、任务与协同记录。

## 5. 验证策略

- 单元：超时校验上下界；hold/watch/查询/清理（resolve、drop registration、skip_all）；prompts 内置默认集合、排序、移除。
- 集成（runner）：到期工具失败 + 运行继续 + 迟到回答冲突；hold 后跨截止时间仍待回答并可回答成功。
- 全量：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-features`。
- 已知既有偶发：`dsh-infra` `model::store::tests` 的临时目录以 `pid + 纳秒` 命名，高并发下可能碰撞导致 `nested/models.json` 父目录被并行用例删除；隔离运行通过，与本轮改动无关，复跑全量通过。
