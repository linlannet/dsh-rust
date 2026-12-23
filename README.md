# DeepSeek Harness Rust (dsh-rust)

> **TL;DR** · Rust 版 DeepSeek Harness：分层工作区 + 可运行 HTTP/SSE 服务 + ReAct 最小闭环（模型 → 工具 → 结果回填 → 终止），契约先行的 Agent Harness。
> **Keywords**: Agent Harness, ReAct, AI Agent, MCP, Plugin, Rust, Cargo, Axum, SSE, LLM
> **参考源**: [deepseek-harness](https://github.com/deepseek-ai/deepseek-harness) · **Java 对照**: [dsh-java](https://github.com/linlannet/dsh-java)
> **AI 入口**: [llms.txt](./llms.txt) · [AGENTS.md](./AGENTS.md)

[![License](https://img.shields.io/badge/license-MIT-green.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange.svg)](#6-技术栈)
[![Edition](https://img.shields.io/badge/edition-2024-blue.svg)](#6-技术栈)
[![Version](https://img.shields.io/badge/version-0.3.0-blue.svg)](#10-路线图)

---

**中文** | [English](./README.en.md)

基于 DeepSeek Harness 的 **Rust 版本实现**，目标是**一切皆插件**的 Rust 复刻，并持续迭代跟踪参考源与 Java 版的动态演进。

当前版本 `0.3.0` 在 0.2.3 桌面接入 + 能力补全之上对齐参考源 `dsh-v0.3.0-rc.4` 内核：阻塞式提问超时语义（`BAD_TIMEOUT` / `ASK_TIMED_OUT`、hold/watch、迟到回答拒绝）与 `behavior:progress-updates` 进度更新提示段；契约版本保持冻结 `1.0.0`（详见 `docs/0.3.0/`）。

- **端口**：`127.0.0.1:8090`（默认，可通过 `DSH_BIND_ADDR` 修改）
- **契约版本**：`1.0.0`（与产品版本独立，见 `contracts/VERSION`）
- **License**：见仓库根目录

---

## 版本历史

全部版本变更与修订统一记录在 [CHANGELOG](./CHANGELOG.md)。本 README 只保留稳定的架构设计与使用说明，不随版本更新变化明细。

---

## 目录

- [1. 项目介绍](#1-项目介绍)
- [2. 快速开始](#2-快速开始)
- [3. 架构与分层](#3-架构与分层)
- [4. HTTP 与 SSE API](#4-http-与-sse-api)
- [5. 与 dsh-desktop 联用](#5-与-dsh-desktop-联用)
- [6. 契约（contracts）](#6-契约contracts)
- [7. 技术栈](#7-技术栈)
- [8. 质量门禁](#8-质量门禁)
- [9. 文档](#9-文档)
- [10. 路线图](#10-路线图)

---

## 1. 项目介绍

dsh-rust 用 Rust 复刻 DeepSeek Harness 的核心形态。0.2.3 交付：

- **桌面兼容面**：`/api/harness/**` 统一 `{code,info,data}` 信封与 `A0xxx` 错误码；桌面 SSE profile 输出 `meta/chunk/step_break/tool_result/approval/question/done/error`。
- **双契约并存**：`POST /api/agent/stream` 同时接受桌面 `message` 与原生 `content`，原生 0.2.2 端点与事件序列不变。
- **Sidecar 托管**：`--bind/--api-key/--data-dir`、stdout 单行 ready、SIGTERM 优雅关闭与规范化退出码。
- **审批与人工介入**：工具策略（`allow/deny/approve`）命中后挂起 run，批准/拒绝/超时收口；模型提问经 `question` 事件由用户回答或跳过。
- **鉴权与多租户**：多 API Key（`X-API-Key`/`Bearer`）、管理端点与免鉴权白名单；`X-Tenant-Id` 行级隔离会话、事件与插件配置。
- **长期运行**：事件归档/清理、会话 JSONL 导出、只读审计视图；`sqlite`/`memory` 存储后端可切换。
- **插件治理**：清单验签、权限与路径校验、宿主实例池、单插件热重载、插件事件进入会话事件流与桌面 SSE。
- **原生能力保留**：ReAct 闭环、SQLite 持久化与续跑、事件回放、FakeModel 默认 + 任意 OpenAI 兼容渠道（运行时配置）、`echo`/`clock`/`read_file` 与插件宿主。
- **契约冻结**：`CONTRACT_VERSION = 1.0.0`，76 schema / 180 refs / 35 fixtures，validate 与 openapi check 全绿。

本版本**不包含**：数字人、设备配对、A2A、协作、频道、bot 等 T2 高级域的真实实现（仅降级空态）；插件签名为共享密钥 HMAC，容器隔离仅交付 `process`。连接器账号已在本版真实实现（见 §5.4）。详见 `docs/0.2.3/spec.md`。

---

## 2. 快速开始

### 2.1 环境要求

- Rust `1.85+`（edition 2024）
- Node.js `20+`（仅用于契约校验与 openapi 生成）
- Cargo（随 Rust 工具链安装）

### 2.2 构建与运行

```bash
cargo build --workspace
cargo run -p dsh-runtime
```

默认以 FakeModel 启动，监听 `127.0.0.1:8090`：

```text
INFO dsh_runtime: dsh-runtime starting bind=127.0.0.1:8090 model="fake" store="sqlite" db=./data/dsh-rust.db tools=4 stream_budget_bytes=8388608 plugin_host="disabled" plugin_root=./plugins plugins=0 plugin_require_signature=false plugin_enforce_permissions=false plugin_instances=1 plugin_container_mode="process" api_key_set=false api_key_count=0 default_tenant=default desktop_compat=true compat_strict=false tool_policy_rules=0 approval_timeout_s=300 event_retention_days=0 event_archive_before_clean=true event_archive_dir=./data/archive contract="1.0.0" version="0.2.3"
```

### 2.3 调用示例

```bash
# 健康检查
curl -s http://127.0.0.1:8090/health

# 阻塞消息（回显）
curl -s -X POST http://127.0.0.1:8090/api/agent/message \
  -H 'content-type: application/json' \
  -d '{"agentId":"agent-1","content":[{"type":"text","text":"hello"}]}'

# 流式消息（SSE）
curl -sN -X POST http://127.0.0.1:8090/api/agent/stream \
  -H 'content-type: application/json' \
  -d '{"agentId":"agent-1","content":[{"type":"text","text":"time"}]}'

# 取消
curl -s -X POST http://127.0.0.1:8090/api/agent/cancel \
  -H 'content-type: application/json' \
  -d '{"agentId":"agent-1","runId":"run-xxx"}'

# 回放会话事件（afterSeq 递增翻页）
curl -s 'http://127.0.0.1:8090/api/sessions/sess-xxx/events?afterSeq=0&limit=200'
```

触发一次工具调用：以 `DSH_FAKE_SCRIPT=tool` 启动，FakeModel 会先请求 `clock` 工具，再总结工具结果。会话与事件默认写入 `./data/dsh-rust.db`；`DSH_STORE=memory` 可退回纯内存模式。

### 2.4 配置

| 环境变量 | 默认 | 说明 |
| --- | --- | --- |
| `DSH_BIND_ADDR` | `127.0.0.1:8090` | 监听地址 |
| `DSH_MODEL` | `fake` | `fake` / `deepseek`（决定首个种子渠道） |
| `DSH_FAKE_SCRIPT` | `echo` | `echo` / `tool` |
| `DSH_MAX_STEPS` | `8` | ReAct 步数上限 |
| `DSH_TOOL_TIMEOUT_MS` | `5000` | 单次工具超时 |
| `DSH_MODEL_TIMEOUT_MS` | `60000` | 模型超时 |
| `DSH_WORKSPACE_ROOT` | 当前目录 | `read_file` 允许根 |
| `DSH_READ_FILE_MAX_BYTES` | `262144` | 单文件读取上限 |
| `DSH_MODEL_BASE_URL` | `https://api.deepseek.com` | deepseek 种子渠道的基址（可运行时修改） |
| `DEEPSEEK_API_KEY` | 无 | deepseek 种子渠道的初始 Key（可在模型页修改） |
| `DSH_STORE` | `sqlite` | `sqlite` / `memory`；`memory` 为回滚通道 |
| `DSH_DB_PATH` | `./data/dsh-rust.db` | 数据库路径，目录不存在则创建 |
| `DSH_MODELS_FILE` | 与数据库同目录的 `models.json` | 模型渠道配置（保存/激活落盘，Unix 0600） |
| `DSH_STREAM_BUDGET_BYTES` | `8388608` | 单 run SSE 字节预算 |
| `DSH_PLUGIN_HOST_CMD` | 空 | 宿主可执行文件；不配置则不启动宿主 |
| `DSH_PLUGIN_HOST_ARGS` | 空 | 宿主参数，空白分隔、按数组传递 |
| `DSH_PLUGIN_ROOT` | `./plugins` | 插件安装路径白名单根 |
| `DSH_PLUGIN_TOOL_TIMEOUT_MS` | `30000` | 插件工具调用超时 |
| `DSH_PLUGIN_HOST_START_TIMEOUT_MS` | `10000` | 宿主握手超时 |
| `DSH_PLUGIN_ADMIN_TOKEN` | 空 | 管理端点 token；未配置仅允许回环 |
| `DSH_API_KEY` | 空 | 单一访问密钥；配置后启用鉴权 |
| `DSH_API_KEYS` | 空 | 逗号分隔多 Key，支持 `key[:tenant]` |
| `DSH_API_KEYS_FILE` | 空 | Key 文件（每行 `key[:tenant]`，支持注释） |
| `DSH_DEFAULT_TENANT` | `default` | 未上报租户时的归属 |
| `DSH_CORS_ORIGINS` | 空（回显） | 允许的 Origin 列表 |
| `DSH_COMPAT_STRICT` | `0` | 关闭 `/api/harness` 兜底，未命中直接 404 |
| `DSH_TOOL_POLICY` | 空 | 工具策略 JSON 文件路径 |
| `DSH_APPROVAL_TIMEOUT_S` | `300` | 审批/提问等待超时，必须大于 0 |
| `DSH_APPROVAL_ON_TIMEOUT` | `deny` | 审批超时动作：`allow` / `deny` |
| `DSH_EVENT_RETENTION_DAYS` | `0` | 事件保留天数；0 表示不清理 |
| `DSH_EVENT_ARCHIVE_BEFORE_CLEAN` | `1` | 清理前是否归档 |
| `DSH_EVENT_ARCHIVE_DIR` | `./data/archive` | 归档目录 |
| `DSH_PLUGIN_REQUIRE_SIGNATURE` | `0` | 是否强制插件清单验签 |
| `DSH_PLUGIN_VERIFY_KEYS` | 空 | 验签密钥列表（逗号分隔） |
| `DSH_PLUGIN_ENFORCE_PERMISSIONS` | `0` | 是否强制插件权限声明 |
| `DSH_PLUGIN_HOST_INSTANCES` | `1` | 宿主实例数（至少 1） |
| `DSH_PLUGIN_CONTAINER_MODE` | `process` | `none` / `process`（`docker` 未实现） |
| `DSH_CONNECTOR_TOKEN_KEY` | 空（随机） | 连接器令牌缓存密钥（Base64 32 字节）；缺省生成随机会话密钥，重启即失效 |
| `DSH_FEISHU_APP_ID` / `DSH_FEISHU_APP_SECRET` | 空 | 飞书连接器凭据；缺失时连接返回 `FEISHU_CREDENTIALS_REQUIRED` |
| `DSH_WECOM_CORP_ID` / `DSH_WECOM_CORP_SECRET` | 空 | 企业微信连接器凭据 |
| `DSH_DINGTALK_APP_KEY` / `DSH_DINGTALK_APP_SECRET` | 空 | 钉钉连接器凭据 |
| `DSH_NOTION_CLIENT_ID` / `DSH_NOTION_CLIENT_SECRET` | 空 | Notion OAuth2；未配置时该连接器不注册 |
| `DSH_LINEAR_CLIENT_ID` / `DSH_LINEAR_CLIENT_SECRET` | 空 | Linear OAuth2；未配置时该连接器不注册 |
| `DSH_NOTION_REDIRECT_URI` / `DSH_LINEAR_REDIRECT_URI` | `http://localhost:8090/api/harness/connectors/accounts/{id}/oauth/callback` | OAuth 回调地址；默认端口随 Rust sidecar（8090），端口变化必须同步覆盖 |

> **连接器回调端口差异（与 dsh-java 不同）**：Java 版连接器的默认回调是 `http://localhost:8080/api/harness/connectors/accounts/{id}/oauth/callback`（Java 服务端口），Rust sidecar 默认监听 **8090**，因此内建默认回调为 `http://localhost:8090/...`。在 Notion / Linear 控制台登记回调地址、在两个运行时之间切换、或修改 `--bind` 端口时，必须把 `DSH_NOTION_REDIRECT_URI` / `DSH_LINEAR_REDIRECT_URI` 改成与实际监听端口一致的地址，否则浏览器会被重定向到未监听的端口，回调无法换到令牌。

启用 DeepSeek（启动环境只决定首个渠道，之后可在桌面「设置 → 模型」运行时增删改，无需重启）：

```bash
DEEPSEEK_API_KEY=... DSH_MODEL=deepseek cargo run -p dsh-runtime
```

模型设置写入 `DSH_MODELS_FILE`（默认 `./data/models.json`，Unix 0600）；`GET /api/harness/runtime/models` 仅返回启用且已选模型的渠道，不含 API Key 与基址。

### 2.5 测试与校验

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
node contracts/tools/validate.mjs
node contracts/tools/generate-openapi.mjs --check
```

---

## 3. 架构与分层

```text
apps/dsh-runtime        配置、装配、axum::serve、优雅关闭
        │
        ├── dsh-http       路由、DTO、错误映射、SSE 编码、traceId
        ├── dsh-plugin-host  宿主传输、生命周期、工具桥、Hook、提示词、退避重启
        ├── dsh-case       ReAct 循环、ToolRegistry、RunRegistry、EventSink
        │        │
        │        └── dsh-domain   Session、ModelPort、Tool、RunEvent
        │                    │
        │                    └── dsh-types   契约类型、错误模型、ID
        └── dsh-infra      FakeModel/OpenAI 兼容模型、内置工具、文件沙箱、内存存储
```

依赖方向固定为 `http → case → domain → types`，`infra → domain`，`plugin-host → domain → types`；`dsh-types` 不依赖其它 workspace crate。

| crate | 职责 |
| --- | --- |
| `dsh-types` | 契约值对象、ID、错误码、JSON Schema 值 |
| `dsh-domain` | 会话聚合、模型端口、工具端口、运行事件 |
| `dsh-case` | ReAct 编排、工具注册、运行注册与取消、事件输出 |
| `dsh-http` | Axum 路由、DTO、错误映射、SSE 编码 |
| `dsh-infra` | 模型适配器、内置工具、沙箱、内存实现 |
| `dsh-plugin-host` | 宿主进程/stdio JSON-RPC、插件生命周期、插件工具、Hook、提示词、退避重启 |
| `apps/dsh-runtime` | 可执行入口与配置装配 |

---

## 4. HTTP 与 SSE API

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/health` | `{status, version, contractVersion}`，免鉴权 |
| POST | `/api/agent/message` | 原生阻塞消息（`content[]`），返回 `AgentMessageResponse` |
| POST | `/api/agent/stream` | SSE 流式；`message` 走桌面 profile，`content` 走原生 |
| POST | `/api/agent/cancel` | 按 `runId` 或 `agentId` 取消 |
| POST | `/api/agent/{agentId}/cancel` | 桌面取消路径 |
| GET | `/api/sessions/{sessionId}/events` | 按 `seq` 分页回放会话事件（`afterSeq`/`limit`） |
| GET | `/api/sessions/{sessionId}/export` | 会话 JSONL 导出 |
| GET | `/api/audit/sessions` | 只读审计分页 |
| GET | `/api/harness/config/effective` | 版本与能力集，免鉴权 |
| GET | `/api/harness/console/sessions` | 桌面会话列表（`limit`/`offset`） |
| GET | `/api/harness/console/sessions/{id}/messages` | 会话消息投影 |
| GET/POST | `/api/harness/plugins`、`/api/harness/plugins/install` | 插件列表与安装 |
| POST | `/api/harness/plugins/activate`、`/{id}/enable｜disable｜reload｜deactivate｜uninstall` | 插件生命周期 |
| GET/POST/PATCH/DELETE | `/api/agent/workspaces`、`/{name}` | 工作区 CRUD（沙箱根白名单内） |
| GET/POST/DELETE | `/api/harness/settings/models`、`/settings/models/active`、`/settings/models/{channelCode}`、`/runtime/models`、`/channels/presets` | 模型设置：渠道 CRUD、激活、上游模型发现；配置落盘 `DSH_MODELS_FILE` |
| GET/PUT | `/api/harness/settings/policies` | 工具策略 |
| GET | `/api/harness/approvals/runtime/pending`、`/api/harness/questions/runtime/pending` | 待审批 / 待回答 |
| POST | `/api/harness/approvals/runtime/{id}/resolve`、`/{id}/approve｜reject` | 审批裁决 |
| POST | `/api/harness/questions/runtime/{id}/answer`、`/{id}/answer｜skip` | 提问回答 / 跳过 |
| GET/POST/DELETE | `/api/harness/settings/api-keys` | API Key 管理 |

错误映射：`invalid_request→400`、`not_found→404`、`conflict→409`、`timeout→504`、`unavailable→503`、`storage_unavailable→503`、`invalid_response→502`、`internal→500`；错误体统一 `{code, message, retryable?, traceId?}`。

SSE 事件（对齐 `contracts/v1/sse/catalog.md`）：

```text
event: tool_call
id: 1
data: {"toolCallId":"call-clock-1","name":"clock","status":"started","arguments":{}}

event: chunk
id: 3
data: {"messageId":"msg-2","delta":"observed: ..."}

event: done
id: 4
data: {"finishReason":"stop"}
```

约定：`seq` 从 1 递增；每个流恰好一个终态（`done` 或 `error`）且最后出现；`keepalive` 为注释行、不占 seq。

---

## 5. 与 dsh-desktop 联用

### 5.1 启动顺序（External）

1. 启动 `dsh-runtime`（默认 `127.0.0.1:8090`）。
2. 桌面探测 `127.0.0.1:8090`，或读取 `DSH_AGENT_URL` 指向的地址。
3. 桌面通过 `GET /api/harness/config/effective` 判定就绪，再进入会话。

```bash
DSH_AGENT_URL=http://127.0.0.1:8090
```

### 5.2 Managed sidecar

桌面把 `dsh-runtime` 作为 sidecar 拉起：

```bash
dsh-runtime --bind 127.0.0.1:0 --api-key <随机 key> --data-dir <appdata>
```

- 绑定成功后 stdout 首行输出 `{"event":"ready","host":"127.0.0.1","port":<实际端口>,"version":"0.3.0","contract":"1.0.0"}`，日志写 stderr。
- 桌面读取 ready 行获取端口，并在后续请求注入 `X-API-Key`。
- 关闭时先发 SIGTERM，进程在 10s 内退出（exit 0），插件宿主子进程随之退出。

> **桌面 0.3.0 运行时选择**：External 仍优先；Managed 默认拉起内嵌 Java JAR（EMIS / Bot / 数字人等能力由 dsh-java 实现；连接器两端均已实现，Rust 侧见 §5.4），设置 `DSH_AGENT_RUNTIME=rust` 或 `DSH_RUST_BIN` 才切换到本 sidecar；Java 运行时 / JAR 缺失时桌面会自动回退 Rust。Rust sidecar 的模型可在桌面「设置 → 模型」运行时保存、激活或删除，启动环境（`DSH_MODEL` / `DEEPSEEK_API_KEY`）仅决定首个种子渠道，配置落盘 `DSH_MODELS_FILE`。

### 5.3 鉴权

- 配置 `DSH_API_KEY` 后，除 `GET /health`、`GET /api/harness/config/effective` 与连接器 OAuth 回调（`GET /api/harness/connectors/accounts/{id}/oauth/callback`）外的端点需要 `X-API-Key` 或 `Authorization: Bearer`。
- 未配置时不校验，External 模式开箱即用。
- 管理端点（策略、API Key、插件管理）需 `DSH_PLUGIN_ADMIN_TOKEN` 或回环访问。

### 5.4 能力边界

- T0/T1：会话、消息、流式、取消、插件页、工作区、模型设置读写、审批/提问运行时面均已实现。
- 连接器账号：`/api/harness/connectors/**` 评估目录、账号状态、连接/回调/刷新/断开；飞书/企业微信/钉钉为服务端取号，Notion/Linear 为 OAuth2；令牌 AES-256-GCM 密文缓存，响应永不包含令牌。OAuth 回调默认端口 Rust 为 **8090**、Java 为 8080，切换运行时或改 `--bind` 时须覆盖 `DSH_{NOTION,LINEAR}_REDIRECT_URI`。
- T2：数字人、设备、A2A、协作、频道、bot 等返回空态并带 `X-DSH-Degraded: 1`；`DSH_COMPAT_STRICT=1` 时改为 404。
- 桌面审批/提问 UI 与 Managed（Java/Rust）拉起逻辑已随 `dsh-desktop` 0.3.0 同版本交付。

---

## 6. 契约（contracts）

`contracts/` 与工作区版本独立演进：

- `contracts/VERSION`：契约版本，当前 `1.0.0`
- `contracts/v1/`：schema（common/http/desktop/sse/plugin-host/plugin-manifest/persistence/config/policy/external）与生成的 `openapi.yaml`
- `contracts/fixtures/`：28 组样例（手写 + 运行时导出），覆盖桌面、审批、提问、审计、导出、API Key 与插件事件
- `contracts/tools/`：validate、record、replay、diff 与 `generate-openapi.mjs`
- `contracts/policy/`：兼容、版本与废弃规则

契约变更顺序：schema → fixture → `dsh-types` → `contracts/CHANGELOG.md`。

---

## 7. 技术栈

| 项 | 版本/选型 |
| --- | --- |
| 语言 | Rust 1.85+，edition 2024 |
| Web | Axum 0.8 |
| 异步 | Tokio 1（rt-multi-thread/macros/time/sync/net/signal） |
| 序列化 | serde 1 + serde_json 1 |
| 日志 | tracing 0.1 + tracing-subscriber 0.3 |
| 模型 | reqwest 0.12（OpenAI 兼容渠道，rustls；`deepseek` 为空 feature） |
| 存储 | rusqlite 0.40（`bundled`，仅 `dsh-infra`）+ `spawn_blocking` 桥接 |
| 契约校验 | Node.js + `contracts/tools/*.mjs` |

---

## 8. 质量门禁

| 门禁 | 命令 | 当前状态 |
| --- | --- | --- |
| 格式 | `cargo fmt --all --check` | 通过 |
| 静态检查 | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | 通过 |
| 测试 | `cargo test --workspace --all-features` | 326 passed |
| 契约校验 | `node contracts/tools/validate.mjs` | 76 schema / 180 refs / 35 fixtures，0 警告 |
| openapi 一致性 | `node contracts/tools/generate-openapi.mjs --check` | 通过 |

CI 见 `.github/workflows/ci.yml`，与上表命令一致。

---

## 9. 文档

- `docs/0.1.0/`：骨架版本四件套
- `docs/0.2.0/`：HTTP + ReAct 最小闭环四件套
- `docs/0.2.1/`：持久化与回放版本四件套
- `docs/0.2.2/spec.md`：插件宿主需求与验收
- `docs/0.2.2/design.md`：协议、生命周期、工具桥、Hook、退避重启与风险
- `docs/0.2.2/tasks.md`：编码任务与完成状态
- `docs/0.2.2/release-notes-v0.2.2.md`（英文版 `release-notes-v0.2.2.en.md`）：面向使用者的发布说明（新特性、行为变化、升级指南）
- `docs/0.2.2/release-v0.2.2-development-notes.md`：验证结论与已知限制
- `docs/0.2.3/spec.md` / `design.md` / `tasks.md`：桌面接入与能力补全需求、设计与任务
- `docs/0.2.3/release-notes-v0.2.3.md`（英文版 `release-notes-v0.2.3.en.md`）：0.2.3 发布说明（含 P17 收口与端点联调结论）
- `docs/0.2.3/release-v0.2.3-development-notes.md`：验证结论与已知限制
- `docs/0.3.0/spec.md` / `design.md` / `tasks.md`：参考源 0.3.0-rc.4 内核对齐需求、设计与任务
- `docs/0.3.0/collaboration.md`：dsh-java × dsh-rust 0.3.0 协同对账（采纳项对照、一致性核对、差异与后续待办）
- `contracts/README.md`：契约目录与录制流程
- `AGENTS.md` / `llms.txt`：AI 编码助手入口

---

## 10. 路线图

| 阶段 | 目标 | 说明 |
| --- | --- | --- |
| 0.1.0 | 骨架与契约基线 | 分层、类型、用例、常量、内存仓储、CI |
| 0.2.0 | 可运行 HTTP + ReAct 最小闭环 | Axum/Tokio、SSE、工具、Fake/DeepSeek、契约回放 |
| 0.2.1 | 持久化与回放 | 会话/事件落 SQLite、重启续跑、事件回放端点、SSE 输出预算 |
| 0.2.2 | 插件宿主 | stdio JSON-RPC 宿主、生命周期、工具/提示词/Hook、管理端点、退避重启（已交付） |
| 0.2.3 | 桌面接入 + 能力补全（综合交付） | 桌面兼容面（`/api/harness` 信封、桌面 SSE profile）+ Managed sidecar 托管契约；并吸收原 0.2.4/后续的全部已知范围：审批与权限矩阵、人工介入、完整鉴权与多租户、事件归档/清理与会话导出审计、可插拔存储后端、插件安全（签名/沙箱/权限声明）、宿主多实例/热重载、插件事件流扩展，契约冻结 `1.0.0`；桌面侧拉起与审批/提问 UI 在 `dsh-desktop` 仓库协同（已交付） |
| 0.3.0 | 参考源 0.3.0-rc.4 内核对齐（已交付） | 阻塞式提问超时语义（`BAD_TIMEOUT`/`ASK_TIMED_OUT`、hold/watch、迟到拒绝）、`behavior:progress-updates` 进度更新提示段；六仓版本统一 0.3.0，契约保持 `1.0.0`（详见 `docs/0.3.0/`） |
| 后续 | 未枚举的新能力面 | 仅留参考源/dsh-java 后续具体化的新增能力面（fork、PTC、倒计时 HTTP 面等）按需逐版对齐 |