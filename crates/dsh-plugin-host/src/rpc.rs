//! JSON-RPC 2.0 信封编解码与错误映射。
//!
//! 字段以 `contracts/v1/plugin-host/envelope.schema.json` 为准。

use dsh_types::{Error, ErrorCode, JsonValue};
use serde::{Deserialize, Serialize};

/// 协议版本。
pub const PROTOCOL_VERSION: &str = "dsh-plugin-host/1";
/// 单帧最大字节数。
pub const MAX_FRAME_BYTES: usize = 256 * 1024;

/// 客户端请求帧。
#[derive(Debug, Serialize)]
pub struct RequestFrame<'a> {
    /// 固定 `2.0`。
    pub jsonrpc: &'static str,
    /// 请求 ID。
    pub id: u64,
    /// 方法名。
    pub method: &'a str,
    /// 参数。
    pub params: JsonValue,
}

/// 客户端通知帧（无 ID）。
#[derive(Debug, Serialize)]
pub struct NotificationFrame<'a> {
    /// 固定 `2.0`。
    pub jsonrpc: &'static str,
    /// 方法名。
    pub method: &'a str,
    /// 参数。
    pub params: JsonValue,
}

/// 宿主返回的错误对象。
#[derive(Debug, Clone, Deserialize)]
pub struct RpcError {
    /// 错误码。
    pub code: i64,
    /// 错误信息。
    pub message: String,
    /// 附加数据，可能携带 `code` 稳定错误码。
    #[serde(default)]
    pub data: Option<JsonValue>,
}

/// 宿主发来的帧。
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum Incoming {
    /// 成功响应。
    Response {
        /// 固定 `2.0`。
        jsonrpc: String,
        /// 请求 ID。
        id: u64,
        /// 结果。
        result: JsonValue,
    },
    /// 错误响应。
    Failure {
        /// 固定 `2.0`。
        jsonrpc: String,
        /// 请求 ID。
        id: u64,
        /// 错误对象。
        error: RpcError,
    },
    /// 宿主主动通知。
    Notification {
        /// 固定 `2.0`。
        jsonrpc: String,
        /// 方法名。
        method: String,
        /// 参数。
        #[serde(default)]
        params: JsonValue,
    },
}

impl Incoming {
    /// 响应类帧的请求 ID。
    pub fn id(&self) -> Option<u64> {
        match self {
            Self::Response { id, .. } | Self::Failure { id, .. } => Some(*id),
            Self::Notification { .. } => None,
        }
    }
}

/// 编码请求帧（不含换行）。
pub fn encode_request(id: u64, method: &str, params: JsonValue) -> Result<String, Error> {
    let frame = RequestFrame {
        jsonrpc: "2.0",
        id,
        method,
        params,
    };
    serde_json::to_string(&frame).map_err(encode_error)
}

/// 编码通知帧（不含换行）。
pub fn encode_notification(method: &str, params: JsonValue) -> Result<String, Error> {
    let frame = NotificationFrame {
        jsonrpc: "2.0",
        method,
        params,
    };
    serde_json::to_string(&frame).map_err(encode_error)
}

/// 解码一行宿主输出。
pub fn decode(line: &str) -> Result<Incoming, Error> {
    if line.len() > MAX_FRAME_BYTES {
        return Err(Error::new(
            ErrorCode::InvalidResponse,
            format!("plugin host frame exceeds {MAX_FRAME_BYTES} bytes"),
        ));
    }
    serde_json::from_str(line).map_err(|error| {
        Error::new(
            ErrorCode::InvalidResponse,
            format!("plugin host returned invalid json: {error}"),
        )
    })
}

/// 把宿主错误映射为领域错误；优先使用 `data.code` 中的稳定错误码。
pub fn rpc_error_to_error(error: &RpcError) -> Error {
    let mapped = error
        .data
        .as_ref()
        .and_then(|data| data.get("code"))
        .and_then(JsonValue::as_str)
        .and_then(error_code_from_str)
        .unwrap_or(match error.code {
            -32601 => ErrorCode::NotFound,
            -32602 => ErrorCode::InvalidRequest,
            _ => ErrorCode::Internal,
        });
    Error::new(
        mapped,
        format!("plugin host error {}: {}", error.code, error.message),
    )
}

fn encode_error(error: serde_json::Error) -> Error {
    Error::new(
        ErrorCode::Internal,
        format!("failed to encode plugin host frame: {error}"),
    )
}

fn error_code_from_str(value: &str) -> Option<ErrorCode> {
    [
        ErrorCode::InvalidRequest,
        ErrorCode::NotFound,
        ErrorCode::Conflict,
        ErrorCode::Timeout,
        ErrorCode::Cancelled,
        ErrorCode::Internal,
        ErrorCode::Unavailable,
        ErrorCode::StorageUnavailable,
        ErrorCode::InvalidResponse,
        ErrorCode::StreamBudgetExceeded,
    ]
    .into_iter()
    .find(|code| code.as_str() == value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_request_with_contract_keys() {
        let line =
            encode_request(7, "tools/call", serde_json::json!({"name": "t"})).expect("encode");
        let value: JsonValue = serde_json::from_str(&line).expect("json");
        assert_eq!(value["jsonrpc"], "2.0");
        assert_eq!(value["id"], 7);
        assert_eq!(value["method"], "tools/call");
        assert_eq!(value["params"]["name"], "t");
    }

    #[test]
    fn decodes_three_incoming_shapes() {
        let response =
            decode(r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#).expect("response");
        assert_eq!(response.id(), Some(1));

        let failure =
            decode(r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"no method"}}"#)
                .expect("failure");
        assert!(matches!(failure, Incoming::Failure { .. }));

        let notification =
            decode(r#"{"jsonrpc":"2.0","method":"events/publish","params":{"a":1}}"#)
                .expect("notification");
        assert!(matches!(notification, Incoming::Notification { .. }));
        assert_eq!(notification.id(), None);
    }

    #[test]
    fn rejects_oversized_and_malformed_frames() {
        let oversized = "x".repeat(MAX_FRAME_BYTES + 1);
        assert_eq!(
            decode(&oversized).expect_err("oversized").code(),
            ErrorCode::InvalidResponse
        );
        assert_eq!(
            decode("{not json").expect_err("malformed").code(),
            ErrorCode::InvalidResponse
        );
    }

    #[test]
    fn maps_rpc_errors_to_domain_codes() {
        let mapped = rpc_error_to_error(&RpcError {
            code: -32000,
            message: "boom".to_string(),
            data: Some(serde_json::json!({"code": "unavailable"})),
        });
        assert_eq!(mapped.code(), ErrorCode::Unavailable);

        let missing_method = rpc_error_to_error(&RpcError {
            code: -32601,
            message: "no method".to_string(),
            data: None,
        });
        assert_eq!(missing_method.code(), ErrorCode::NotFound);
    }
}
