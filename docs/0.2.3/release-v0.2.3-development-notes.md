# dsh-rust v0.2.3 开发说明（验证结论与已知限制）

> 状态：**P1–P19 已完成（含桌面 Managed 拉起协同、运行时模型设置与连接器账号）**｜P17 收口：版本号、README/AGENTS/llms、CHANGELOG、三仓协同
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
| `cargo test --workspace --all-features` | **326 passed / 0 failed** |
| `node contracts/tools/validate.mjs` | **76 schema / 180 refs / 35 fixtures / 0 warnings** |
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

## 五、参考源 alpha.4 同步（2026-12-11）

- 判定：上游四项中只采纳工具 `environmentMode` 元数据；fork inclusive seq、compaction handoff、session-store 原型名防护在本仓无对应组件，未移植（详见 design §十六）。
- 实施：`ToolDescriptor` 增加可选 `environment_mode`（serde 小写 bound/explicit/independent，缺省 None 等价 independent）；内置 `read_file`=bound，`clock`/`echo`/`ask_user_question`=independent；插件工具默认缺失。契约 schema 同步新增可选属性，`CONTRACT_VERSION` 保持 1.0.0。
- 验证：`cargo fmt --all --check` 与 `cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过；`cargo test --workspace --all-features` 326 passed / 0 failed；`node contracts/tools/validate.mjs` 0 警告、`node contracts/tools/generate-openapi.mjs --check` 无差异。

## 六、实现收口与文档核对（2026-12-12）

> 与 dsh-java 0.2.3 同日「实现收口与设计文件归档」对齐；本仓为 sidecar 形态，无设计文件归档动作，收口聚焦采纳项复核与文档口径统一。

- **采纳项复核**：alpha.4 唯一采纳项（工具 `environmentMode` 元数据）已落地并保持零行为变化，内置工具声明与插件工具缺省语义符合 design §十六；fork inclusive seq、compaction handoff、session-store 原型名防护三项维持「不适用/不移植」判定，不新增无对应组件的功能。
- **门禁复核**：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-features`（326 passed / 0 failed）、`node contracts/tools/validate.mjs`（76 schema / 180 refs / 35 fixtures / 0 warnings）、`node contracts/tools/generate-openapi.mjs --check`（无差异）全部通过。
- **同日进度补齐**：P19 连接器账号面（7 端点 + 5 Provider + AES-256-GCM 令牌缓存）落地并与 dsh-java `dsh-connector-providers` 逐条对齐，连接器从 T2 降级面移出；详见 §七。
- **文档口径统一**：`CHANGELOG.md` 的 DeepSeek 限制描述对齐「单渠道已端到端联调」结论；`llms.txt` 契约统计由 65/149/28 修正为 76/180/35，并补记 `environmentMode` 元数据；中英发布说明与开发说明同步收口。
- **版本不变**：产品版本 `0.2.3`、契约版本 `1.0.0`、发布日期与三仓协同口径均不变；P19 新增 `aes-gcm`/`base64` 为「不新增依赖」的唯一例外（仅 `dsh-infra`，登记于 design §3.8 / spec 非目标 5 / AGENTS），无数据库表变更。

## 七、连接器账号同步（dsh-java 0.2.3 `plugins/dsh-connector-providers`，2026-12-12）

> 背景：dsh-java 0.2.3 新增 `dsh-connector-providers` 插件（飞书/企业微信/钉钉服务端取号 + Notion/Linear OAuth2），桌面「扩展 → 连接器」可用；Rust sidecar 此前仅有 T2 空态。本次按 design §3.8 补齐等价实现。

- **契约**：新增 `connector-diagnostic` / `connector-account-status` / `connector-assessment` 与三个响应信封 schema、3 组 fixtures（017/018/019），`openapi.yaml` 再生成；连接器从 `/api/harness` 降级面移出。
- **实现**：`dsh-types::connector` 值对象、`dsh-domain::connector` 端口/注册表/状态机（一次性 state TTL 600s、恒定时间比较、被动刷新、本地优先登出）、`dsh-case::connector` 用例与 7 条评估目录、`dsh-infra::connector`（AES-256-GCM 密文缓存 + 5 个 Provider）、`dsh-http::compat::connector` 七个端点。
- **与 Java 对齐**：评估目录顺序（feishu/wecom/dingtalk/notion/linear/tencent-docs/tencent-meeting）、厂商错误归类（响应不可解析 → `*_TOKEN_FETCH_FAILED` 可重试；厂商明确拒绝 → `*_TOKEN_REJECTED` 不可重试）、令牌缓存读写失败折叠为状态诊断（`CONNECT_FAILED`/`AUTHORIZATION_FAILED`/`REFRESH_FAILED`/`TOKEN_CACHE_UNAVAILABLE`，可重试）、`/accounts` 按 `connectorId` 升序，逐条对齐 dsh-java 0.2.3。
- **鉴权**：OAuth 回调加入免鉴权白名单（浏览器直达），其余端点仍需 API Key；回调安全性由一次性 `code` + 600s `state` 保证。
- **依赖例外**：`aes-gcm 0.10` + `base64 0.22` 仅进入 `dsh-infra`，已在 `design.md` §3.8、`spec.md` 非目标第 5 条与 `AGENTS.md` 登记。
- **验证**：`cargo test --workspace --all-features` 326 passed / 0 failed；契约 76 schema / 180 refs / 35 fixtures / 0 warnings；二进制冒烟确认 `connectors=3`、7 条评估、账号列表非空、未知 id 400、其余 T2 路径仍带 `X-DSH-Degraded: 1`。
- **版本不变**：产品 `0.2.3`、契约 `1.0.0`；无数据库表变更。
