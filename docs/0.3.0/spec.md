# DeepSeek Harness Rust 参考源 0.3.0-rc.4 内核对齐规格

> 对齐基线：参考源 `dsh-v0.2.3-alpha.4`（`da0d984253`，2026-12-05）→ `dsh-v0.3.0-rc.4`（`9e7a095561`，2026-12-17）。
> 区间统计：1193 个提交 / 899 个非合并提交，8676 个文件（+266135 / −175006）；途经 `v0.3.0-alpha.1`、`v0.3.0-rc.1`、`v0.3.0-rc.2`、`v0.3.0-rc.3`、`v0.3.0-rc.4`。
> 同步日期：2026-12-23。范围：dsh-rust 内核（先于 dsh-desktop / dsh-mobile 协同）；与 dsh-java 0.3.0 对齐同时推进。跨仓对账见 `collaboration.md`。
> 状态：本轮采纳项 R1–R2 已实施并通过全量回归；不新增 Maven/Cargo 依赖、不改契约 schema/字段；2026-12-23 产品确认六仓统一升至 0.3.0（契约版本保持 1.0.0）。

## 1. 适用范围与判定口径

1. 仅采纳与 dsh-rust 现有能力同构的**行为级净增量**；dsh-rust 以 HTTP/SSE 服务 + ReAct 闭环 + 插件宿主 + 桌面兼容面为边界。
2. 延续 0.2.3 的排除口径：Client/Desktop、CUA 桌面控制全家、IM bot 运行时、Forge、账号体系、llm-pi-ai 适配器、exec-host 远程执行主机、telemetry/product analytics、CI 审批策略、纯快照与内部重构。
3. 参考源已移除或 dsh-rust 无对应能力的项在 §3/§4 标注结论，不做机械移植。

## 2. 采纳项

### R1 阻塞式提问超时语义（对齐 0.3.0-rc.2 user-questions）

对应提交：`c79e59dc25`、`c552bf2e6d`、`61b7ec9427`、`58bbb97548`、`04f04888bd`、`6ea9455a3d`。

#### 2.1 Business Rules

1. 阻塞提问时长由宿主配置（`ToolPolicyRuntime::approval_timeout()`，默认 300s）；模型面 `ask_user_question` Schema 不变（与上游 legacy 模式一致，不向模型暴露 timeout 参数）。
2. 时长必须是 1 至 2147483647 毫秒之间的正整数，否则以 `BAD_TIMEOUT` 拒绝（`ErrorCode::InvalidRequest`，消息 `BAD_TIMEOUT: timeout must fit a positive platform timer`），且不创建问题单、不挂起运行。
3. 到期无人回答时，工具调用以失败结果返回：`ErrorCode::Timeout`，消息以 `ASK_TIMED_OUT:` 开头；问题单立即终态（`skipped` / `resolved_at` 写入）并退出待回答列表，迟到回答返回 `conflict`。
4. 问题所有者可调用 `hold_question_timeout(questionId)` 永久取消本次超时；`question_timeout(questionId)` 返回 `{remainingMs, held}`（已 hold 时 `remainingMs = None`）；`question_timeout_ms(questionId)` 返回配置时长。未知或已决问题返回 `None`/`false`。
5. 超时状态在问题已决（回答/跳过）、运行登记释放、`skip_all_questions` 关闭清理时同步移除；hold 生效后 runner 不再按原截止时间判定超时，继续等待回答或取消信号。
6. 取消运行、用户跳过、回答接受的既有语义与工具结果结构保持不变（`{submitted: true, answers}` / `{submitted: false, skipped: true, reason}`）。

#### 2.2 Acceptance Criteria

1. [超时到期] → [工具调用 `status = failed`、错误码 `timeout`、消息含 `ASK_TIMED_OUT`；运行继续完成且 `pending_questions` 为空]。
2. [超时后迟到回答] → [`resolve_question` 返回 `conflict`]。
3. [hold 后超过原截止时间] → [问题仍在待回答列表、运行未结束；随后回答成功并清理超时状态]。
4. [时长为 0 或超过 2147483647ms] → [`BAD_TIMEOUT`，不挂起]。
5. [`question_timeout` 查询] → [未 hold 返回不大于配置时长的剩余毫秒；hold 后 `held=true`、`remainingMs=null`；已决/未知返回 `None`]。

### R2 多步工具执行进度更新提示（对齐 0.3.0 progress-updates）

对应提交：`4ed4fe5b48`（`packages/context/progress-updates`）。

#### 2.3 Business Rules

1. 新增内置提示词段落 `behavior:progress-updates`（宿主全局 `plugin_id = None`，order 1：位于人设 order 0 之后），固定文本：
   > Send the user a 1–2 sentence update before starting and at natural checkpoints so they can follow along. Say what you just found or finished, and what you're doing next.
2. `PromptSet::with_builtin_defaults()` 创建带内置段落的集合；`PromptSet::remove_section(name)` 可卸载（含内置与插件段落），返回移除数量。
3. `dsh-runtime` 始终把同一 `PromptSet` 注入 `AgentService`（无论插件宿主是否启用），并在启用插件宿主时把该集合同时交给 `PluginHostService`，保持插件段落与内置段落的统一排序与截断。
4. 段落仅注入模型请求的首条 system 消息，不写入会话消息（沿用既有约定）。

#### 2.4 Acceptance Criteria

1. [内置默认集合包含 progress-updates 且人设段落 order 0 在前] → [合并结果中人设文本先于进度更新文本]。
2. [`remove_section("behavior:progress-updates")`] → [返回 1 且合并结果不再包含该文本；再次调用返回 0]。
3. [未配置 `DSH_PLUGIN_HOST_CMD`] → [模型请求仍包含 progress-updates 段落]。

## 3. 上游已移除 / 已满足 / 不适用项

| 上游项 | dsh-rust 结论 |
| --- | --- |
| `session-fork-stored-cut` / fork origin / fork 持久化校验 | dsh-rust 未提供 `session.fork` 能力，不适用（后续若引入 fork 按该口径实现） |
| `session-history-events`（移除 session/page） | dsh-rust 无 `session/page` 端点，历史读取为事件列表，已满足 |
| `ptc` 系列与 `disableNodeApi` | 无 PTC 工具与 Typert 运行时，不适用 |
| `workflow-ralph-removal` | 无 workflow/Ralph 工具，已满足 |
| `agent-loop` 声明式 agents 配置移除 | 无该配置键，不适用 |
| `chat-preset` 限定工具与省略工作目录提示 | 无内置 chat preset，不适用 |
| `tool-bash` 可选运行时描述 | 无 bash 工具，不适用 |
| `tool-fs-search` ripgrep 退出码 2 保留部分结果 | 无 fs_search 工具（仅有 `read_file`），不适用 |
| `mcp-client` 探针 authorization 字段 | 无 MCP 客户端；且上游该字段已 revert，不采纳 |
| `latest-reminder` 非法 timeZone 报错 | 无时区提示词上下文（`clock` 工具不注入时区设置），不适用 |
| `llm-pi-ai` 1.10.0 目录 / 图片 2000px / Anthropic conversation updates | pi-ai 专属；dsh-rust 自有 ModelRuntime/OpenAI 兼容适配，延续排除 |
| DeepSeek 模型列表变化日志 | dsh-rust `model/discovery.rs` 无列表加载日志，不适用 |
| CUA 自动拒绝 / 审批 30s 超时 | CUA 域排除；审批仍按 `DSH_APPROVAL_TIMEOUT_S` 既有语义 |

## 4. 排除项（延续既有口径）

1. **CUA 全家**：`cua-default-enabled`、`cua-*`、`computer-use-skill`、`app-cast`、`cua-animations`。
2. **exec-host 远程执行主机**：`tool-exec-host`/`exec-host-policy`/`exec-host-ssh`/allowed-hosts 等。
3. **Client / Desktop / Web UI**：plugin-manager 改版、sidechat、rewind 移除、connectors 导入、deepseek-chat-import、device-hub、liveshare、forge、inspector、telemetry/product analytics。
4. **IM / vendor**：Thread-as-Chat、adapter-lark/qq/telegram。
5. **内部重构与生成物**：session-projection/session-data/agent-loop-testkit 重构、快照与目录、CI 审批策略。
6. **Subagent / Office**：continuable providers、本机子级执行主机继承；Office 预览帧上限、libreoffice-kit 升级。

## 5. 约束与验证

- 不新增 Cargo 依赖；分层不变（`http → case → domain → types`，`plugin-host → domain`）；不改既有契约 schema/字段、SSE 事件名与 DTO（新增 `QuestionTimeoutView` 仅在 `dsh-types` 内定义，未接入 HTTP DTO/OpenAPI）。
- 验证：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-features`（详见 `tasks.md` §4）。
