# dsh-rust v0.2.3 开发说明（验证结论与已知限制）

> 状态：**草案**｜P1–P8 已完成，P9–P16 待完成
>
> 依赖上游：`docs/0.2.3/{spec,design,tasks}.md`｜契约版本：`1.0.0-draft.1`

## 一、交付范围

| 阶段 | 内容 | 出口 |
| --- | --- | --- |
| P1 | 契约与 fixtures（桌面兼容面） | `validate.mjs` 0 warning、`generate-openapi --check` 无差异 |
| P2 | 兼容层骨架（信封/错误码/CORS/健康/鉴权中间件） | 桌面 `readHealth` 通过 |
| P3 | 会话与消息只读面 + 租户隔离基础 | A2/A5 通过 |
| P4 | 对话面（SSE profile + 取消） | A3/A4 通过 |
| P5 | 插件页 + 降级面 + API Key | A6/A7/A8 通过 |
| P6 | Sidecar 托管契约（CLI/ready/SIGTERM/退出码/smoke） | A10/A11/A12 通过 |
| P7 | 审批与权限矩阵（策略/审批单/挂起恢复） | A13 通过 |
| P8 | 人工介入（question 事件/回答端点） | A14 通过 |

## 二、验证结论

| 门禁 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过 |
| `cargo test --workspace` | **214 passed / 0 failed** |
| `node contracts/tools/validate.mjs` | **56 schema / 115 refs / 22 fixtures / 0 warnings** |
| `node contracts/tools/generate-openapi.mjs --check` | 无差异 |
| `sidecar-smoke`（Unix） | spawn → ready → `/health` → SIGTERM → exit 0 |
| 分层检查 | `dsh-domain` 未引入 tokio/axum/rusqlite |

### 关键链路自测

1. **双契约分流**：桌面体（`message`）输出 `meta → chunk* → step_break → tool_result → done`；原生体仍走 0.2.2 `sse::encode`。
2. **审批**：命中 `approve` → 挂起 → 批准恢复 / 拒绝终止 / 超时按策略 / 取消收尾；重复决策 `A0409`、未知 `A0404`。
3. **人工介入**：`ask_user_question` → `QuestionAsked` → 回答继续 / 跳过继续 / 超时跳过 / 取消终止；重复回答 `A0409`。
4. **关闭编排**：先拒绝在途审批，再跳过在途提问，run 不卡死。

### 测试覆盖分布（概要）

| 位置 | 覆盖 |
| --- | --- |
| `dsh-types` | 策略匹配、审批/提问类型序列化、ID 与错误码 |
| `dsh-case` | runner 判定链、审批/提问挂起与恢复、run 注册表清理、租户过滤 |
| `dsh-http` | 信封/错误码、桌面 fixtures、SSE profile、审批/提问端点、鉴权与 CORS |
| `apps/dsh-runtime` | CLI 解析、参数覆盖、SIGTERM、`sidecar-smoke` |

## 三、已知限制

- 本草案未覆盖 P9–P16：多 key 鉴权、多租户行级隔离、事件治理、可插拔存储、插件安全、宿主多实例/热重载、插件事件流、契约冻结 1.0.0。
- 多租户当前仅完成 `TenantContext` 与基础字段透传，行级隔离与跨租户不可见测试在 P10 补齐。
- `GET /api/harness/plugins` 已统一为桌面数组形态，0.2.2 对象形态不再返回。
- DeepSeek 真实模型未联调；桌面审批/提问 UI 需在 `dsh-desktop` 仓库协同合入。
- 版本号仍为 `0.2.2`，P17 收口时统一 bump 到 `0.2.3` 并同步 `/health`、`config/effective`。

## 四、P17 剩余事项

- `README.md` / `README.en.md`：新增「与 dsh-desktop 联用」章节、完整配置表、路线图合并 0.2.3。
- `AGENTS.md` / `llms.txt`：兼容面约定、双契约分流、事件白名单、兜底范围、分层约束。
- 版本号 `0.2.2 → 0.2.3` 与契约版本、发布说明最终化。
- 与 `dsh-desktop` 协同发布确认。
