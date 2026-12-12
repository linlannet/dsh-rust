//! 宿主工具桥：把宿主 `tools/list` 的工具包装为 [`dsh_domain::Tool`]，
//! 通过覆写 `call_async` 转发 `tools/call`。

use std::sync::Arc;
use std::time::Duration;

use dsh_domain::{BoxFuture, Tool};
use dsh_types::{Error, ErrorCode, JsonSchema, JsonValue, PluginId, ToolDescriptor};
use tokio::sync::{RwLock, Semaphore};

use crate::client::PluginHostClient;
use crate::security::Permissions;

/// 工具名前缀：`plugin__{pluginId}__{toolName}`。
pub fn prefixed_tool_name(plugin_id: &PluginId, tool_name: &str) -> String {
    format!("plugin__{plugin_id}__{tool_name}")
}

/// 宿主暴露的工具；只能通过 `call_async` 调用（同步 `call` 会报错）。
pub struct PluginTool {
    client: Arc<RwLock<PluginHostClient>>,
    plugin_id: PluginId,
    tool_name: String,
    descriptor: ToolDescriptor,
    timeout: Duration,
    semaphore: Arc<Semaphore>,
    permissions: Permissions,
}

impl PluginTool {
    /// 从 `tools/list` 返回的单个工具 JSON 构造；缺少 `name` 时返回 `None`。
    pub fn from_host_tool(
        client: Arc<RwLock<PluginHostClient>>,
        plugin_id: PluginId,
        raw: &JsonValue,
        timeout: Duration,
        semaphore: Arc<Semaphore>,
        permissions: Permissions,
    ) -> Option<Self> {
        let tool_name = raw.get("name").and_then(|value| value.as_str())?;
        let description = raw
            .get("description")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        let input_schema = raw
            .get("inputSchema")
            .cloned()
            .and_then(JsonSchema::from_object)
            .unwrap_or_else(JsonSchema::empty_object);
        let output_schema = raw
            .get("outputSchema")
            .cloned()
            .and_then(JsonSchema::from_object);
        Some(Self {
            client,
            plugin_id: plugin_id.clone(),
            tool_name: tool_name.to_string(),
            descriptor: ToolDescriptor {
                name: prefixed_tool_name(&plugin_id, tool_name),
                description,
                input_schema,
                output_schema,
                environment_mode: None,
            },
            timeout,
            semaphore,
            permissions,
        })
    }

    /// 原始工具名（不含前缀）。
    pub fn tool_name(&self) -> &str {
        &self.tool_name
    }

    /// 所属插件 ID。
    pub fn plugin_id(&self) -> &PluginId {
        &self.plugin_id
    }
}

impl Tool for PluginTool {
    fn descriptor(&self) -> ToolDescriptor {
        self.descriptor.clone()
    }

    fn call(&self, _arguments: JsonValue) -> Result<JsonValue, Error> {
        Err(Error::new(
            ErrorCode::Internal,
            "plugin tool must be called via call_async",
        ))
    }

    fn call_async<'a>(
        &'a self,
        arguments: JsonValue,
    ) -> Option<BoxFuture<'a, Result<JsonValue, Error>>> {
        Some(Box::pin(async move {
            // P13：工具名与路径参数在进入宿主前按清单权限校验。
            if !self.permissions.allows_tool(&self.tool_name) {
                return Err(Error::new(
                    ErrorCode::InvalidRequest,
                    format!(
                        "plugin permission denied: tool not allowed: {}",
                        self.tool_name
                    ),
                ));
            }
            self.permissions.validate_arguments(&arguments)?;
            let permit = self.semaphore.acquire().await.map_err(|_| {
                Error::new(
                    ErrorCode::Internal,
                    "plugin tool in-flight semaphore closed",
                )
            })?;
            let params = serde_json::json!({
                "name": self.tool_name,
                "arguments": arguments,
            });
            let result = {
                let client = self.client.read().await;
                client.call("tools/call", params, self.timeout).await?
            };
            drop(permit);
            map_call_result(&result)
        }))
    }
}

/// 把宿主 `tools/call` 结果映射为运行时结果。
///
/// - `isError == true` → 以拼接文本为消息返回 `conflict` 错误；
/// - 否则把 `content[]` 中的文本块拼接，包装为 `{"result": text}` 返回；
/// - 缺少 `content` → `invalid_response`。
pub fn map_call_result(result: &JsonValue) -> Result<JsonValue, Error> {
    let is_error = result
        .get("isError")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let content = result
        .get("content")
        .and_then(|value| value.as_array())
        .ok_or_else(|| {
            Error::new(
                ErrorCode::InvalidResponse,
                "tools/call result missing content",
            )
        })?;
    let mut text = String::new();
    for block in content {
        if block.get("type").and_then(|value| value.as_str()) == Some("text") {
            if let Some(value) = block.get("text").and_then(|value| value.as_str()) {
                text.push_str(value);
            }
        }
    }
    if is_error {
        return Err(Error::new(ErrorCode::Conflict, text));
    }
    Ok(serde_json::json!({ "result": text }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_block(text: &str) -> JsonValue {
        serde_json::json!({ "type": "text", "text": text })
    }

    #[test]
    fn maps_text_content_to_result() {
        let result = serde_json::json!({
            "content": [text_block("hello "), text_block("world")],
        });
        let mapped = map_call_result(&result).expect("ok");
        assert_eq!(mapped["result"], "hello world");
    }

    #[test]
    fn maps_is_error_to_conflict() {
        let result = serde_json::json!({
            "content": [text_block("boom")],
            "isError": true,
        });
        let error = map_call_result(&result).expect_err("conflict");
        assert_eq!(error.code(), ErrorCode::Conflict);
        assert_eq!(error.message(), "boom");
    }

    #[test]
    fn missing_content_is_invalid_response() {
        let result = serde_json::json!({ "isError": false });
        let error = map_call_result(&result).expect_err("invalid response");
        assert_eq!(error.code(), ErrorCode::InvalidResponse);
    }

    #[test]
    fn non_text_blocks_are_ignored() {
        let result = serde_json::json!({
            "content": [
                serde_json::json!({ "type": "image", "data": "x" }),
                text_block("only text"),
            ],
        });
        let mapped = map_call_result(&result).expect("ok");
        assert_eq!(mapped["result"], "only text");
    }

    #[test]
    fn prefixed_name_uses_double_underscore_separator() {
        let id = PluginId::parse("my.plugin").expect("id");
        assert_eq!(prefixed_tool_name(&id, "now"), "plugin__my.plugin__now");
    }
}
