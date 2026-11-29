# dsh-rust v0.2.3 发布说明（草案）

> 状态：**草案**｜P1–P8 已完成，P9–P16 待完成｜发布日期：待定
>
> 上一版本：v0.2.2 ｜ 契约版本：`1.0.0-draft.1`（P16 完成后冻结为 `1.0.0`）
>
> 主题：**在不破坏原生契约的前提下，让 rust 服务长出桌面认识的皮，并补齐审批与人工介入。**

## 一、亮点

1. **桌面兼容层**：`/api/harness/**` 统一 `{code,info,data}` 信封与 A 编码错误，新增 CORS、降级标记与桌面 SSE profile；`dsh-desktop` 可直接以 External 模式接入。
2. **双契约并存**：同一 `POST /api/agent/stream` 同时接受桌面体（`message`）与原生体（`content`），分别走桌面 profile 与 0.2.2 原生事件序列；原生契约不回退。
3. **Sidecar 托管契约**：CLI 参数、stdout 单行 ready、SIGTERM 优雅关闭与退出码约定，满足 Tauri Managed 模式拉起。
4. **审批与权限矩阵**：`ToolPolicy` 支持通配与参数条件；命中 `approve` 时挂起 run，桌面批准/拒绝后恢复或终止，超时按策略处理。
5. **人工介入**：模型调用 `ask_user_question` 发起提问，run 挂起等待；回答或跳过都作为工具结果让推理继续，超时自动跳过。

## 二、新增能力

### 2.1 桌面兼容面

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/harness/config/effective` | 版本、契约版本、能力集，桌面健康检查使用 |
| GET | `/api/harness/console/sessions` | 会话摘要列表（`limit/offset`） |
| GET | `/api/harness/console/sessions/{id}/messages` | 会话历史消息投影 |
| POST | `/api/agent/stream` | 桌面体分流到桌面 SSE profile |
| POST | `/api/agent/{agentId}/cancel` | 按 `agentId` 取消运行 |
| GET | `/api/harness/plugins` | 桌面数组形态插件列表 |
| POST | `/api/harness/plugins/{id}/activate|deactivate` | 插件启停映射 |
| GET/POST | `/api/agent/workspaces**` | 工作区 CRUD（白名单内） |
| GET | `/api/harness/settings/models**` | 模型设置只读面 |

未命中的 `/api/harness/*` 返回空态并带 `X-DSH-Degraded: 1`；`DSH_COMPAT_STRICT=1` 时改为 404。

### 2.2 审批与策略

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/harness/approvals/runtime/pending` | 待审批列表 |
| POST | `/api/harness/approvals/runtime/{id}/resolve` | 桌面实际路径，`verdict=ALLOW_ONCE｜ALLOW_SESSION｜DENY｜CANCEL` |
| POST | `/api/harness/approvals/{id}/approve|reject` | 设计路径，`approve` 可携带修改后参数 |
| GET/PUT | `/api/harness/settings/policies` | 读取/替换内存策略 |

- 判定链：PRE Hook 短路 → 策略 → 工具执行 → POST Hook。
- 未配置策略时 `default=allow`，行为与 0.2.2 一致。
- 审批超时默认 `deny`，可配置；关闭时在途审批统一拒绝。

### 2.3 人工介入

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/harness/questions/runtime/pending` | 待回答问题列表 |
| POST | `/api/harness/questions/runtime/{id}/answer` | 桌面实际路径，提交 `answers` |
| POST | `/api/harness/questions/{id}/answer|skip` | 设计路径 |

- 模型调用内置工具 `ask_user_question` 触发，run 挂起并发出 `QuestionAsked`。
- 桌面 SSE 新增 `question` 事件；原生 `sse::encode` 跳过该事件。
- 回答/跳过均作为工具成功结果，run 继续；超时按跳过处理，取消则终止运行。

### 2.4 Sidecar 托管

- `--version` / `--help` / `--bind` / `--api-key` / `--data-dir`；未知参数中文报错并 `exit 2`。
- 监听成功后 stdout 输出单行 JSON ready，日志走 stderr。
- SIGTERM 优雅关闭；配置/绑定错误 `exit 1`，正常关闭 `exit 0`。
- 提供 Unix `sidecar-smoke`：spawn → ready → `/health` → SIGTERM → exit 0。

### 2.5 新增配置

| 环境变量 | 默认 | 说明 |
| --- | --- | --- |
| `DSH_API_KEY` | 空（不校验） | 兼容面访问密钥，支持 `X-API-Key` 与 `Authorization: Bearer` |
| `DSH_CORS_ORIGINS` | Tauri/localhost 列表 | 允许的 Origin |
| `DSH_COMPAT_STRICT` | `0` | 关闭 `/api/harness` 兜底 |
| `DSH_TOOL_POLICY` | 空 | 工具策略 JSON 文件路径 |
| `DSH_APPROVAL_TIMEOUT_S` | `300` | 审批/提问等待超时，`0` 非法 |
| `DSH_APPROVAL_ON_TIMEOUT` | `deny` | 审批超时动作：`allow｜deny` |

## 三、行为变化与升级指南

- **破坏性变更**：`GET /api/harness/plugins` 由 0.2.2 的 `{plugins,hostAvailable}` 对象改为桌面数组信封 `data: HarnessPlugin[]`。
- 原生插件管理端点（`/api/harness/plugins/install` 等）保持 0.2.2 契约，不加信封。
- 原生 SSE 事件序列不变；`approval`/`question` 仅出现在桌面 profile。
- 未配置 `DSH_TOOL_POLICY` 时不启用审批，既有工具调用行为不变。
- 未配置 `DSH_API_KEY` 时不校验，External 模式开箱即用。

## 四、契约与兼容性

- 新增 desktop 信封/DTO、审批、策略与提问 schema；`v1/openapi.yaml` 同步再生成。
- 当前契约统计：**56 schema / 115 refs / 22 fixtures / 0 warnings**。
- 0.2.1/0.2.2 原生契约用例保持全绿。
- `contractVersion` 仍为 `1.0.0-draft.1`，P16 完成后再冻结为 `1.0.0`。

## 五、验证结果

| 门禁 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过 |
| `cargo test --workspace` | **214 passed / 0 failed** |
| `node contracts/tools/validate.mjs` | 56 schema / 115 refs / 22 fixtures / 0 warnings |
| `node contracts/tools/generate-openapi.mjs --check` | 无差异 |
| `sidecar-smoke`（Unix） | 通过 |

## 六、已知限制与未完成项

本草案仅覆盖 P1–P8，以下能力仍在后续阶段：

- P9：多 key 鉴权、API Key 管理端点、完整 Bearer 白名单。
- P10：多租户行级隔离与跨租户不可见测试（当前仅完成租户上下文与基础字段）。
- P11：事件归档/清理、会话导出与审计。
- P12：可插拔存储后端。
- P13：插件签名、沙箱与权限声明。
- P14：宿主多实例/容器隔离与热重载细粒度。
- P15：插件事件流扩展（`session_event` + SSE）。
- P16：契约冻结 `1.0.0` 与全量 fixture 回放。
- P17：README/AGENTS 更新、版本号 `0.2.2 → 0.2.3`、英文版说明与 `dsh-desktop` 协同发布确认。
- DeepSeek 真实模型仍未联调；桌面审批/提问 UI 需在 `dsh-desktop` 仓库协同合入。
