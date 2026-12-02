# dsh-rust v0.2.3 开发说明（验证结论与已知限制）

> 状态：**P1–P18 已完成（含桌面 Managed 拉起协同与运行时模型设置）**｜P17 收口：版本号、README/AGENTS/llms、CHANGELOG、三仓协同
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
| P18 | 运行时模型设置（渠道 CRUD/激活/发现 + JSON 原子落盘） | 模型页全链路通过 |

## 二、验证结论

| 门禁 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | 通过 |
| `cargo test --workspace --all-features` | **306 passed / 0 failed** |
| `node contracts/tools/validate.mjs` | **70 schema / 159 refs / 32 fixtures / 0 warnings** |
| `node contracts/tools/generate-openapi.mjs --check` | 无差异 |
| `sidecar-smoke`（Unix） | spawn → ready → `/health` 401/200 → SIGTERM → exit 0；启用 MockHost 时宿主子进程同期回收 |
| 桌面 GUI 冒烟（ManagedRust） | dev 构建拉起 → 对话 → 审批挂起/恢复 → `done` → 优雅退出，无孤儿进程（证据：`dsh-desktop/tests/evidence/gui-managed-rust-smoke.json`） |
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

- DeepSeek 单渠道已完成真实端到端联调（模型发现、桌面契约流式对话、重启后配置保留）；其他真实上游未逐一联调，默认仍为 FakeModel。
- 桌面审批/提问 UI 已随 `dsh-desktop` 0.2.3 合入，ManagedRust sidecar 拉起已交付；多租户 UI 仍为后续版本。
- 插件签名使用共享密钥 HMAC-SHA256（本版不新增依赖），非公钥体系；如需分发信任链需另行替换。
- 容器隔离仅交付 `process`（每实例独立子进程），`docker` 等运行时仅预留接口。
- `GET /api/harness/plugins` 已统一为桌面数组形态，0.2.2 对象形态不再返回。
- 版本号已由 `0.2.2` 升至 `0.2.3`，并同步 `/health`、`config/effective` 与 README。
- Rust sidecar 的模型可在运行时切换（模型页保存/激活/删除）；启动环境（`DSH_MODEL` / `DEEPSEEK_API_KEY`）仅决定首个种子渠道，配置落盘 `DSH_MODELS_FILE`（默认与数据库同目录 `models.json`，Unix 0600）。

## 四、P17 收口结果

- 发布说明已完成：`release-notes-v0.2.3.md` / `release-notes-v0.2.3.en.md`（P17 收口版，含端点联调结论）。
- `README.md` / `README.en.md`：新增「与 dsh-desktop 联用」章节、完整配置表、路线图合并 0.2.3。
- `AGENTS.md` / `llms.txt`：兼容面约定、双契约分流、事件白名单、兜底范围、分层约束。
- 版本号 `0.2.2 → 0.2.3`，同步 `/health`、`config/effective` 与 `CHANGELOG.md`。
- 三仓协同：`dsh-desktop` 交付 `RuntimeHandle::ManagedRust`（ready 行 / SIGTERM / 运行记录）并打包 `dsh-runtime`；`dsh-java` 保持 Managed 默认运行时（连接器 / EMIS / Bot / 数字人），Rust 通过 `DSH_AGENT_RUNTIME=rust` 显式启用。
- 桌面 GUI 冒烟通过：dev 构建 ManagedRust 拉起 → 对话 → 审批挂起/恢复 → `done` → 优雅退出，无孤儿进程（证据：`dsh-desktop/tests/evidence/gui-managed-rust-smoke.json`）；仅剩打 tag 与服务端发布动作。
