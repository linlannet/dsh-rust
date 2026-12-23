# DeepSeek Harness Rust 参考源 0.3.0-rc.4 内核对齐任务清单

> 依赖：0.2.3 ｜ 覆盖：`spec.md` §2（验收 A1–A8）｜ 状态：R1–R2 已完成，产品版本已按 2026-12-23 决策六仓统一升至 0.3.0（见 R5）
> 参考：`design.md` ｜ 上游：`dsh-v0.2.3-alpha.4`（da0d984253）→ `dsh-v0.3.0-rc.4`（9e7a095561），1193 提交 / 899 非合并提交
> 范围边界：仅对齐 dsh-rust 内核；不改 `contracts/v1` 既有 schema/字段，不新增 Cargo 依赖，契约版本保持 1.0.0，不改桌面兼容面 DTO/SSE。

## 阶段总览

| 阶段 | 内容 | 出口 | 状态 |
| --- | --- | --- | --- |
| R0 | 上游同步与适用性筛分 | 采纳 2 项、不适用/已满足 13 项、排除 6 类落文档 | 已完成 |
| R1 | 阻塞式提问超时语义（0.3.0-rc.2 user-questions） | A1–A5 通过 | 已完成 |
| R2 | 进度更新提示段（0.3.0 progress-updates） | A6–A8 通过 | 已完成 |
| R3 | 文档与验证收口 | fmt/clippy/全量测试通过 | 已完成 |
| R4 | 跨仓协同对账（dsh-java × dsh-rust） | 采纳项对照、差异登记、双运行时冒烟与待办落 `collaboration.md` | 已完成 |
| R5 | 版本联动（六仓统一升至 0.3.0） | 六仓版本声明与产物同步 0.3.0，契约保持 1.0.0 | 已完成 |

## R0 上游同步与适用性筛分

- [x] 参考工程 `linlants/deepseek-harness` 快进至 `dsh-v0.3.0-rc.4`（9e7a095561），tags 补齐 alpha.1 / rc.1 / rc.2 / rc.3 / rc.4
- [x] 提交类型与目录分布筛分（fix 289 / feat 153 / test 100 / docs 98 / refactor 92；热点为 CUA、exec-host、客户端 UI、账号导入、IM）
- [x] dsh-rust 能力面核对（无 fork / 无 PTC / 无 workflow-Ralph / 无 chat preset / 无 bash / 无 fs_search / 无 MCP / 无 pi-ai）
- [x] 采纳项与不适用项落 `spec.md` §2/§3/§4 与 `design.md` §1

## R1 阻塞式提问超时语义

- [x] `dsh-types/src/question.rs`：新增 `QuestionTimeoutView { remainingMs, held }` 并从 `lib.rs` 导出
- [x] `dsh-case/src/run_registry.rs`：新增 `MAX_QUESTION_TIMEOUT_MS`、`validate_question_timeout`（0 或超上限 → `BAD_TIMEOUT` / `InvalidRequest`）
- [x] `RunRegistry`：新增 `question_timeouts` 表与 `suspend_question_with_timeout`、`question_timeout`、`question_timeout_ms`、`question_timeout_held`、`hold_question_timeout`
- [x] 清理路径：`resolve_question`、`skip_all_questions`、`RunRegistration::drop` 同步移除超时条目
- [x] `dsh-case/src/runner.rs`：`ask_user_question` 入口校验时长；等待循环支持 hold；到期 `resolve_question(Skip)` 后返回 `Err(Timeout, "ASK_TIMED_OUT: ...")`；回答/跳过/通道关闭/取消分支保持既有结果
- [x] 测试：`run_registry` 新增 3 个用例（时长范围、hold/watch/清理、drop 清理）；`runner` 的旧超时用例改为 `question_timeout_fails_with_ask_timed_out_and_rejects_late_answer`，新增 `question_hold_timeout_prevents_expiry_and_accepts_late_answer`

## R2 进度更新提示段

- [x] `dsh-plugin-host/src/prompts.rs`：新增 `PROGRESS_UPDATES_SECTION` / `PROGRESS_UPDATES_ORDER` / `PROGRESS_UPDATES_TEXT`
- [x] `PromptSet::with_builtin_defaults()`（宿主全局、order 1）与 `PromptSet::remove_section(name)`
- [x] `apps/dsh-runtime/src/main.rs`：启动时创建内置默认集合，同时交给 `PluginHostService::start` 与 `AgentService::with_prompt_source`（无插件宿主时也注入）
- [x] 测试：`prompts.rs` 新增 2 个用例（人设之后排序、按名称移除）

## R3 文档与验证收口

- [x] 新增 `docs/0.3.0/spec.md`、`docs/0.3.0/design.md`、`docs/0.3.0/tasks.md`、`docs/0.3.0/collaboration.md`；`CHANGELOG.md` 新增 `0.3.0` 章节；`AGENTS.md` Key Docs 增补 `docs/0.3.0/`
- [x] `cargo fmt --all --check` 通过
- [x] `cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过
- [x] `cargo test --workspace --all-features`：332 passed / 0 failed（基线 326 + 新增 6；首轮曾遇 `dsh-infra` `model::store::tests::save_then_load_round_trips` 临时目录并行碰撞偶发失败，隔离通过且复跑全量通过，与本轮改动无关）
- [x] 契约未改：`contracts/v1` schema / fixtures / OpenAPI 无差异（本轮未新增或修改契约文件）
- [x] 无新增 Cargo 依赖；契约版本保持 1.0.0；产品版本按 R5 升至 0.3.0

## R4 跨仓协同对账（dsh-java × dsh-rust）

- [x] 产出 `docs/0.3.0/collaboration.md`（与 `dsh-java/docs/0.3.0/collaboration.md` 同内容）：4+2 采纳项对照、行为一致性核对、差异登记、桌面运行时策略与后续协同待办
- [x] 共享项对账：提问超时（上限 2147483647ms、`BAD_TIMEOUT`/`ASK_TIMED_OUT`、hold/watch、迟到拒绝、默认 300s）与进度更新提示（同文本、order 1 位于 persona 后、可卸载）行为一致；已登记超时来源、错误码表征、无 HTTP 倒计时面三项差异
- [x] 双运行时冒烟（2026-12-23，dsh-rust 18091 / dsh-java 18092，均以最新工作区产物）：两端启动正常；`/api/harness/questions/runtime/pending` 与 `/approvals/runtime/pending` 均 200 信封 `code=00000`、`data=[]`；既有差异未变（Rust 独有 `/health`、`info` 为 `ok`/`success`、`config/effective` 体结构不同）
- [x] 协同策略确认：Managed 默认 Java JAR、`DSH_AGENT_RUNTIME=rust`/`DSH_RUST_BIN` 显式切换；契约 1.0.0，不改既有端点/DTO/SSE
- [x] 后续协作待办登记于 `collaboration.md` §4（版本升级节奏、错误码追加、提问倒计时 HTTP 面、Java workflow/Ralph 去留、Rust fork/PTC 评估、桌面兼容面统一）

## R5 版本联动（六仓统一升至 0.3.0，2026-12-23 产品确认）

- [x] **dsh-rust**：`Cargo.toml` workspace 版本 0.2.3 → 0.3.0，`Cargo.lock` 工作区包同步；`/health`、sidecar ready 行与 `config/effective` 运行版本随 `CARGO_PKG_VERSION` 变为 0.3.0；`contracts/fixtures/http/desktop/001-config-effective/response.json` 同步 `"version": "0.3.0"`（契约版本仍为 1.0.0）
- [x] **文档**：`AGENTS.md`、`llms.txt`、`README.md` / `README.en.md` badge/当前版本说明/路线图、`docs/0.3.0/`、CHANGELOG 新增 `0.3.0` 章节；`contracts/CHANGELOG.md` 记录 fixture 运行版本同步
- [x] **同批联动**：dsh-java（12 pom / 15 处）、dsh-desktop、dsh-mobile（0.2.2 → 0.3.0）、dsh-java-plugins、dsh-java-release 均升至 0.3.0
- [x] **验证**：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-features` 通过；0.3.0 产物双运行时冒烟通过（`/health` `version=0.3.0`，见 `collaboration.md` §2.3）
- [x] 契约版本保持 1.0.0；`docs/0.2.x` 与历史 CHANGELOG 保持原样
