# dsh-rust v0.2.2 开发说明（验证结论与已知限制）

> 发布日期：2026-11-29 ｜ 契约版本：`1.0.0-draft.1`（版本不变，新增增量 schema）｜ 依赖上游：`docs/0.2.2/{spec,design,tasks}.md`

## 一、交付范围

| 阶段 | 内容 | 出口 |
| --- | --- | --- |
| P1–P2 | 契约增量、`PluginStatus`/`call_async`/`ToolHook` | 校验通过、既有测试绿 |
| P3 | `dsh-plugin-host` 传输与 RPC（含 MockHost） | 编解码/超时/关联/崩溃可控 |
| P4 | 生命周期 + 工具桥 + 提示词 | 握手→安装→调用→停用→重启对账全链路 |
| P5 | Hook + `dsh-case` 接入 + HTTP 端点 | 插件工具出现在 ReAct 调用链；端点含鉴权与错误映射 |
| P6 | runtime 配置、退避重启、关闭编排 | 启停无残留子进程 |
| P7 | 版本、文档、回归 | 全部门禁绿 |

## 二、验证结论

| 门禁 | 结果 |
| --- | --- |
| `cargo fmt --all --check` | 通过 |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | 通过 |
| `cargo test --workspace --all-features` | **140 passed / 0 failed**（0.2.1 基线 87） |
| `node contracts/tools/validate.mjs` | 33 schema / 70 refs / 14 fixtures / 0 warnings |
| `node contracts/tools/generate-openapi.mjs --check` | 无差异 |
| `cargo tree -p dsh-domain -e no-dev` | 无 tokio/axum/rusqlite |
| `cargo tree -p dsh-plugin-host --depth 1` | 仅 `dsh-domain`、`dsh-types`、tokio |

### 手工冒烟

1. 启用宿主：`GET /api/harness/plugins` → `{"plugins":[],"hostAvailable":true}`；日志 `plugin_host="enabled" plugin_root=… plugins=0`；`SIGINT` 后进程干净退出，无残留 mock 子进程。
2. 宿主命令指向不存在路径：仅一条 `WARN … start_failed`，服务照常启动，`hostAvailable:false`。
3. 关闭编排：`shutdown_gracefully(5s)` 先停用插件再通知宿主，超时强杀。

### 新增测试分布

| 位置 | 数量 | 覆盖 |
| --- | --- | --- |
| `dsh-plugin-host` 单测（rpc/transport/tool/prompts/lifecycle/supervisor/hook） | 23 | 编解码、id 关联、超长行、工具名冲突、提示词排序截断、状态机、退避策略、Hook 映射 |
| `tests/lifecycle.rs` | 4 | 全链路、越界拒绝、未知激活、重启对账 |
| `tests/hook.rs` | 3 | 默认放行、deny 阻断、超时 fail-open |
| `tests/supervisor.rs` | 2 | 崩溃后重启、连续失败停止 |
| `tests/stdio_roundtrip.rs` | 4 | 握手、调用、超时、崩溃（P3 保持） |
| `dsh-case` | 20 | 含 deny 短路与 allow+after |
| `dsh-http` `tests/http_plugins.rs` | 7 | 全链路、fixture 回放、越界、not_found、token、回环、unavailable |

## 三、已知限制

- 插件事件只记日志，不进 SSE；插件贡献的 UI 形态未定义。
- 仓库仅含 `dsh-plugin-host-mock`；真实 Java/Node 宿主由部署方提供，未做联调。
- 管理端点鉴权失败沿用 `invalid_request`（`401`/`unauthorized` 顺延后续版本）。
- 提示词单段 32 KiB / 总量 128 KiB 硬上限。
- 工具超时后底层阻塞任务不可取消（沿用 0.2.1 结论）；插件工具走异步路径，超时后丢弃迟到响应。
- `failed` 插件只能重新 `install` 恢复，不提供自动重试。
- DeepSeek 仍未真实联调。

## 四、回滚

- 运行期：不配置 `DSH_PLUGIN_HOST_CMD` 即禁用插件宿主，其余能力与 0.2.1 一致。
- 代码级：移除 `dsh-plugin-host` workspace 成员与 `AppState.plugins` 即可回到 0.2.1 形态；契约未变更，无需回滚契约。
