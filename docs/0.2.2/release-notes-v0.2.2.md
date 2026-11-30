# dsh-rust v0.2.2 发布说明

> 发布日期：2026-11-29 ｜ 上一版本：v0.2.1 ｜ 契约版本：`1.0.0-draft.1`
>
> 主题：**一切皆插件**——通过 stdio JSON-RPC 接入外部插件宿主，插件可贡献工具、提示词与 Hook 裁决。

## 一、亮点

1. **插件宿主**：新增 `dsh-plugin-host`，用换行分隔 JSON-RPC 2.0 驱动外部宿主进程；协议版本 `dsh-plugin-host/1`，握手不匹配直接失败。
2. **生命周期**：`install → activate → deactivate`，重复调用幂等；`failed` 只能重新 `install` 恢复。
3. **插件工具**：以 `plugin__{pluginId}__{toolName}` 前缀进入同一个 `ToolRegistry`，与内置工具一起被 ReAct 循环调用；停用立即注销。
4. **Hook 裁决**：`PRE_TOOL_USE`/`POST_TOOL_USE` 可返回 `allow`/`block`/`deny`；`deny` 短路不执行工具，结果回填为 `conflict`。Hook 超时或宿主故障一律 fail-open。
5. **提示词注入**：宿主可推送 `prompts/register`，服务按 `order` 拼接为 system 消息注入模型请求，**不写入会话持久化消息**。
6. **自愈**：宿主崩溃后按 1s/2s/4s/8s/16s→30s 退避重启，连续失败 5 次停止；重启后按 `plugin.status` 对账恢复工具。

## 二、新增能力

### 2.1 HTTP 管理端点

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| POST | `/api/harness/plugins/install` | 安装并激活，返回插件状态 |
| GET | `/api/harness/plugins` | 列出插件与 `hostAvailable` |
| POST | `/api/harness/plugins/{pluginId}/deactivate` | 幂等停用，未知插件 `404 not_found` |

```bash
# 安装并激活（sourcePath 必须位于 DSH_PLUGIN_ROOT 之内）
curl -s -X POST http://127.0.0.1:8090/api/harness/plugins/install \
  -H 'content-type: application/json' \
  -H "x-plugin-admin-token: $DSH_PLUGIN_ADMIN_TOKEN" \
  -d '{"pluginId":"demo","pluginVersion":"1.0.0","runtimeType":"JAVA_NATIVE","sourcePath":"./plugins/demo.jar"}'

# 查看状态
curl -s http://127.0.0.1:8090/api/harness/plugins

# 停用
curl -s -X POST http://127.0.0.1:8090/api/harness/plugins/demo/deactivate
```

### 2.2 配置

| 环境变量 | 默认 | 说明 |
| --- | --- | --- |
| `DSH_PLUGIN_HOST_CMD` | 空（禁用） | 宿主可执行文件路径；不配置则不启动宿主 |
| `DSH_PLUGIN_HOST_ARGS` | 空 | 空白分隔的参数，按数组传递，不经 shell |
| `DSH_PLUGIN_ROOT` | `./plugins` | 安装路径白名单根 |
| `DSH_PLUGIN_TOOL_TIMEOUT_MS` | `30000` | 插件工具调用超时，超时返回 `timeout` 不重试 |
| `DSH_PLUGIN_HOST_START_TIMEOUT_MS` | `10000` | 宿主握手超时 |
| `DSH_PLUGIN_ADMIN_TOKEN` | 空 | 管理端点 token；未配置时仅允许回环地址 |

### 2.3 启停行为

- 未配置 `DSH_PLUGIN_HOST_CMD`：启动日志 `plugin_host=disabled`，三个管理端点返回 `unavailable`（`GET` 列表返回 `200 + hostAvailable=false`）。
- 宿主启动失败：只记 `WARN`，服务照常启动，插件工具调用返回 `unavailable`。
- 关闭顺序：停监督器 → 停用插件 → 通知宿主退出 → 5s 宽限 → 强制结束。

## 三、行为变化与升级指南

- `Tool` trait 新增默认方法 `call_async`（默认 `None`）；既有同步工具无需改动，异步工具（插件）覆写后由 `dsh-case` 直接 `await`。
- `ToolRegistry::register` 由 `&mut self` 改为 `&self`；自定义工具注册代码可去掉多余的 `mut`。
- `AppState` 新增 `plugins`、`plugin_admin_token`；未启用插件宿主时行为与 0.2.1 一致。
- 新增 workspace 成员 `dsh-plugin-host`（依赖仅 `dsh-domain`、`dsh-types`）；不配置宿主命令即完全停用插件能力，可作为回滚开关。
- 契约版本不变（`1.0.0-draft.1`）：既有字段与 SSE 事件未改动，仅新增插件相关 schema 与 4 组 fixtures，`openapi.yaml` 随路由表重生成。

## 四、已知限制

- 插件事件只记日志，不进入 SSE（避免扩大 0.2.2 的 SSE 契约）。
- 仓库只提供 `dsh-plugin-host-mock` 用于测试；生产宿主需部署方提供。
- 管理端点本版无 `unauthorized` 错误码，鉴权失败沿用 `invalid_request`（`401` 顺延后续版本）。
- 提示词为单段 32 KiB / 总量 128 KiB 的硬上限；超限从字符边界截断并告警。
- 插件工具名固定前缀 `plugin__`，与内置工具同名冲突时跳过并告警。
