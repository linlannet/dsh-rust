//! 宿主 Hook 桥：把宿主 `hooks/invoke` 包装为 [`dsh_domain::ToolHook`]。
//!
//! `ToolHook` 是同步端口，而客户端是异步的；这里用 [`tokio::runtime::Handle::block_on`]
//! 在阻塞线程上桥接。调用方（dsh-case）必须以 `spawn_blocking` 执行，避免在异步
//! 工作线程上 `block_on` 导致 panic。所有故障（超时、RPC 错误、宿主不可用）都
//! fail-open 为 `Allow` 并记 `warn`，不中断运行。

use std::sync::Arc;
use std::time::{Duration, Instant};

use dsh_domain::{HookDecision, HookOutcome, ToolHook};
use dsh_types::{Error, JsonValue, PluginId};
use tokio::runtime::Handle;
use tokio::sync::RwLock;

use crate::client::PluginHostClient;

/// Hook 调用默认超时（2s）。
pub const DEFAULT_HOOK_TIMEOUT: Duration = Duration::from_secs(2);

/// PRE 钩子点。
const PRE_TOOL_USE: &str = "PRE_TOOL_USE";
/// POST 钩子点。
const POST_TOOL_USE: &str = "POST_TOOL_USE";

/// 宿主 Hook；`plugin_id` 为 `None` 时发全局 Hook（不带 `pluginId` 参数）。
pub struct PluginHook {
    client: Arc<RwLock<PluginHostClient>>,
    plugin_id: Option<PluginId>,
    handle: Handle,
    timeout: Duration,
}

impl PluginHook {
    /// 构造 Hook；必须在 tokio 运行时上下文调用（内部捕获 `Handle::current()`）。
    ///
    /// `timeout` 通常取 [`DEFAULT_HOOK_TIMEOUT`]。`plugin_id` 为 `None` 表示全局 Hook。
    pub fn new(
        client: Arc<RwLock<PluginHostClient>>,
        plugin_id: Option<PluginId>,
        timeout: Duration,
    ) -> Self {
        Self {
            client,
            plugin_id,
            handle: Handle::current(),
            timeout,
        }
    }

    /// 调用一次 `hooks/invoke`，故障一律 fail-open 为 `Allow`。
    fn invoke(&self, hook_point: &str, tool_name: &str, arguments: JsonValue) -> HookOutcome {
        let mut params = serde_json::Map::new();
        if let Some(id) = &self.plugin_id {
            params.insert("pluginId".into(), serde_json::json!(id.to_string()));
        }
        params.insert("hookPoint".into(), serde_json::json!(hook_point));
        params.insert("toolName".into(), serde_json::json!(tool_name));
        params.insert("arguments".into(), arguments);
        let params = JsonValue::Object(params);

        let start = Instant::now();
        // 在阻塞线程上桥接异步调用；外层 timeout 同时约束锁获取与 RPC。
        let outcome = self.handle.block_on(async {
            let client = self.client.read().await;
            tokio::time::timeout(
                self.timeout,
                client.call("hooks/invoke", params, self.timeout),
            )
            .await
        });
        let duration = start.elapsed();

        let decision = match outcome {
            Ok(Ok(result)) => map_invoke_result(&result),
            Ok(Err(error)) => {
                tracing::warn!(
                    target: "dsh_plugin_host",
                    hook_point,
                    tool = tool_name,
                    code = error.code().as_str(),
                    reason = error.message(),
                    "hook invoke failed; failing open"
                );
                HookDecision::Allow
            }
            Err(_) => {
                tracing::warn!(
                    target: "dsh_plugin_host",
                    hook_point,
                    tool = tool_name,
                    "hook invoke timed out; failing open"
                );
                HookDecision::Allow
            }
        };
        HookOutcome { decision, duration }
    }
}

impl ToolHook for PluginHook {
    fn before(&self, tool: &str, arguments: &JsonValue) -> HookOutcome {
        self.invoke(PRE_TOOL_USE, tool, arguments.clone())
    }

    fn after(&self, tool: &str, result: &Result<JsonValue, Error>) -> HookOutcome {
        // POST 仅作通知，arguments 携带执行是否失败；其结果不改变已完成的结果。
        self.invoke(
            POST_TOOL_USE,
            tool,
            serde_json::json!({ "isError": result.is_err() }),
        )
    }
}

/// 把 `hooks/invoke` 结果映射为 [`HookDecision`]；缺失/未知 `decision` 视为 `Allow`。
pub fn map_invoke_result(result: &JsonValue) -> HookDecision {
    let decision = result.get("decision").and_then(|value| value.as_str());
    let reason = result
        .get("reason")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    decision
        .and_then(|value| HookDecision::from_contract(value, reason))
        .unwrap_or(HookDecision::Allow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_allow_block_deny() {
        assert_eq!(
            map_invoke_result(&serde_json::json!({"decision": "allow"})),
            HookDecision::Allow
        );
        assert_eq!(
            map_invoke_result(&serde_json::json!({"decision": "block", "reason": "no"})),
            HookDecision::Block {
                reason: "no".to_string()
            }
        );
        assert_eq!(
            map_invoke_result(&serde_json::json!({"decision": "deny", "reason": "stop"})),
            HookDecision::Deny {
                reason: "stop".to_string()
            }
        );
    }

    #[test]
    fn missing_or_unknown_decision_fails_open() {
        assert_eq!(
            map_invoke_result(&serde_json::json!({})),
            HookDecision::Allow
        );
        assert_eq!(
            map_invoke_result(&serde_json::json!({"decision": "skip"})),
            HookDecision::Allow
        );
        assert_eq!(
            map_invoke_result(&serde_json::json!({"decision": 1})),
            HookDecision::Allow
        );
    }
}
