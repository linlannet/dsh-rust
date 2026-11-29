# dsh-rust v0.2.3 开发说明（验证结论与已知限制）

> 状态：**草案**｜P1–P16 已完成，P17 待完成
>
> 依赖上游：`docs/0.2.3/{spec,design,tasks}.md`｜契约版本：`1.0.0`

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
| P9 | 完整鉴权（多 key/Bearer/白名单/管理端点） | A15 通过 |
| P10 | 多租户（tenant 提取/行级隔离/迁移 0003） | A16 通过 |
| P11 | 事件归档清理 + 会话导出/审计 | A17/A18 通过 |
| P12 | 可插拔存储后端（sqlite/memory 注册表） | A19 通过 |
| P13 | 插件安全（签名/沙箱/权限声明/审计） | A20 通过 |
| P14 | 宿主多实例 + 单插件热重载 | A21 通过 |
| P15 | 插件事件流扩展（`plugin_lifecycle`/`plugin_tool_call` + SSE） | A22 通过 |
| P16 | 契约冻结 1.0.0 + 全量 fixture | A23 通过 |

## 二、验证结论

| 门禁 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过 |
| `cargo test --workspace` | **267 passed / 0 failed** |
| `node contracts/tools/validate.mjs` | **65 schema / 149 refs / 28 fixtures / 0 warnings** |
| `node contracts/tools/generate-openapi.mjs --check` | 无差异 |
| `sidecar-smoke`（Unix） | spawn → ready → `/health` 401/200 → SIGTERM → exit 0 |
| 分层检查 | `dsh-domain` 未引入 tokio/axum/rusqlite |

### 关键链路自测

1. **双契约分流**：桌面体（`message`）输出 `meta → chunk* → step_break → tool_result → done`；原生体仍走 0.2.2 `sse::encode`。
2. **审批**：命中 `approve` → 挂起 → 批准恢复 / 拒绝终止 / 超时按策略 / 取消收尾；重复决策 `A0409`、未知 `A0404`。
3. **人工介入**：`ask_user_question` → `QuestionAsked` → 回答继续 / 跳过继续 / 超时跳过 / 取消终止；重复回答 `A0409`。
4. **关闭编排**：先拒绝在途审批，再跳过在途提问，run 不卡死。
5. **鉴权**：`X-API-Key`/Bearer 多 key、`key[:tenant]` 映射、管理端点仅回显掩码与指纹；无 key 401，`/health` 与 `config/effective` 白名单。
6. **多租户**：会话/事件按 `tenant` 行级隔离；跨租户按不存在处理；迁移 `0003-event-tenant` 唯一约束 `(session_id, tenant, seq)`。
7. **事件治理**：`DSH_EVENT_RETENTION_DAYS` 到期归档为 `<tenant>/<YYYY-MM-DD>.jsonl` 后清理；删除前二次校验在途 run。
8. **插件安全与宿主**：清单 HMAC-SHA256 验签、权限/路径白名单、单插件 `reload`、实例池按插件哈希路由；插件工具调用产出 `plugin_tool_call` 事件，生命周期写入保留会话 `plugin-lifecycle`。

### 测试覆盖分布（概要）

| 位置 | 覆盖 |
| --- | --- |
| `dsh-types` | 策略匹配、审批/提问类型序列化、ID 与错误码、事件类型目录 |
| `dsh-domain` | RunEvent/PluginEventPhase、端口签名 |
| `dsh-case` | runner 判定链、审批/提问挂起与恢复、租户过滤、插件事件发射 |
| `dsh-infra` | SQLite/内存存储租户隔离、归档清理、存储后端参数化 |
| `dsh-http` | 信封/错误码、桌面 fixtures、SSE profile、鉴权/API Key、导出审计、插件端点 |
| `dsh-plugin-host` | 签名验签、权限/路径校验、实例池、reload |
| `apps/dsh-runtime` | CLI 解析、参数覆盖、SIGTERM、`sidecar-smoke`、契约版本 |

## 三、已知限制

- DeepSeek 真实模型未联调；桌面审批/提问/多租户 UI 需在 `dsh-desktop` 仓库协同合入。
- 插件签名使用共享密钥 HMAC-SHA256（本版不新增依赖），非公钥体系；如需分发信任链需另行替换。
- 容器隔离仅交付 `process`（每实例独立子进程），`docker` 等运行时仅预留接口。
- `GET /api/harness/plugins` 已统一为桌面数组形态，0.2.2 对象形态不再返回。
- 版本号仍为 `0.2.2`，P17 收口时统一 bump 到 `0.2.3` 并同步 `/health`、`config/effective` 与 README。

## 四、P17 剩余事项

- `README.md` / `README.en.md`：新增「与 dsh-desktop 联用」章节、完整配置表、路线图合并 0.2.3。
- `AGENTS.md` / `llms.txt`：兼容面约定、双契约分流、事件白名单、兜底范围、分层约束。
- 版本号 `0.2.2 → 0.2.3`，同步产品版本文档与发布说明最终化。
- 与 `dsh-desktop` 协同发布确认。
