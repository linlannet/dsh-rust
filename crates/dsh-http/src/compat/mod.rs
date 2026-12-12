//! 桌面端兼容层（`/api/harness/**`）：统一信封、错误码映射、降级响应。
//!
//! 与 `dsh-desktop/src/types.ts` 的 `ApiEnvelope` 对齐：
//! 成功 `{code:"00000", info:"ok", data:<payload>}`；
//! 错误 `{code:"A0xxx", info:<message>, data:null}`，HTTP 状态码由错误码决定。
//!
//! 0.2.2 原生端点（`/api/agent/*`、`/api/sessions/*`、`/health`）不使用本层信封，
//! 保持既有契约不变（见 docs/0.2.3/design.md §一）。

pub mod api_keys;
pub mod approval;
pub mod connector;
pub mod desktop;
pub mod dto;
pub mod plugin;
pub mod question;
pub mod settings;
pub mod sse_profile;

use axum::Json;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use dsh_types::ErrorCode;
use serde::Serialize;

pub use dto::{
    ApiEnvelope, ConfigEffective, ConversationMessage, HarnessPlugin, ModelSetting, SessionList,
    SessionSummary, WorkspaceEntry,
};

/// 成功业务码。
pub const CODE_OK: &str = "00000";
/// 成功信息。
pub const INFO_OK: &str = "ok";
/// 运行时标识。
pub const RUNTIME_NAME: &str = "dsh-rust";
/// 降级响应标记头名（小写，HTTP 头名大小写不敏感）。
const HEADER_DEGRADED_NAME: HeaderName = HeaderName::from_static("x-dsh-degraded");
/// 降级响应标记头值。
const HEADER_DEGRADED_VALUE: HeaderValue = HeaderValue::from_static("1");

/// 构造成功信封。
pub fn envelope<T: Serialize>(data: T) -> ApiEnvelope<T> {
    ApiEnvelope {
        code: CODE_OK,
        info: Some(INFO_OK.to_string()),
        data,
    }
}

/// 将领域错误码映射为（HTTP 状态码，桌面 A 编码）。
pub fn map_error_code(code: ErrorCode) -> (StatusCode, &'static str) {
    match code {
        ErrorCode::InvalidRequest => (StatusCode::BAD_REQUEST, "A0400"),
        ErrorCode::Unauthorized => (StatusCode::UNAUTHORIZED, "A0401"),
        ErrorCode::NotFound => (StatusCode::NOT_FOUND, "A0404"),
        ErrorCode::Conflict => (StatusCode::CONFLICT, "A0409"),
        ErrorCode::Cancelled => (StatusCode::CONFLICT, "A0409"),
        ErrorCode::Timeout => (StatusCode::GATEWAY_TIMEOUT, "A0504"),
        ErrorCode::StreamBudgetExceeded => (StatusCode::GATEWAY_TIMEOUT, "A0504"),
        ErrorCode::Internal | ErrorCode::InvalidResponse => {
            (StatusCode::INTERNAL_SERVER_ERROR, "A0500")
        }
        ErrorCode::Unavailable | ErrorCode::StorageUnavailable => {
            (StatusCode::SERVICE_UNAVAILABLE, "A0503")
        }
    }
}

/// 构造兼容层错误响应（4xx/5xx 信封，data 为 null）。
pub fn error_response(code: ErrorCode, info: impl Into<String>) -> Response {
    let (status, a_code) = map_error_code(code);
    let body = ApiEnvelope::<()> {
        code: a_code,
        info: Some(info.into()),
        data: (),
    };
    (status, Json(body)).into_response()
}

/// 给响应附加降级标记头。
fn mark_degraded(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(HEADER_DEGRADED_NAME, HEADER_DEGRADED_VALUE);
    response
}

/// 未实现的 GET 兼容端点：返回 `{code:"00000", info:"ok", data:[]}` 并标降级。
pub fn degraded_get_response() -> Response {
    let body = ApiEnvelope::<Vec<()>> {
        code: CODE_OK,
        info: Some(INFO_OK.to_string()),
        data: Vec::new(),
    };
    mark_degraded((StatusCode::OK, Json(body)).into_response())
}

/// 未实现的非 GET 兼容端点：返回 `{code:"00000", data:null}` 并标降级。
pub fn degraded_other_response() -> Response {
    let body = ApiEnvelope::<()> {
        code: CODE_OK,
        info: None,
        data: (),
    };
    mark_degraded((StatusCode::OK, Json(body)).into_response())
}

/// 严格模式（`DSH_COMPAT_STRICT=1`）下未实现端点返回 404 信封。
pub fn strict_not_found_response() -> Response {
    error_response(ErrorCode::NotFound, "endpoint not implemented")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_serializes_contract_fields() {
        let json = serde_json::to_value(envelope(vec![1, 2, 3])).unwrap();
        assert_eq!(json["code"], "00000");
        assert_eq!(json["info"], "ok");
        assert_eq!(json["data"], serde_json::json!([1, 2, 3]));
    }

    #[test]
    fn error_response_uses_a_code_and_null_data() {
        let response = error_response(ErrorCode::Unauthorized, "bad key");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let (status, a) = map_error_code(ErrorCode::Unauthorized);
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(a, "A0401");
    }

    #[test]
    fn all_error_codes_map_to_http_and_a_code() {
        let cases = [
            (ErrorCode::InvalidRequest, StatusCode::BAD_REQUEST, "A0400"),
            (ErrorCode::Unauthorized, StatusCode::UNAUTHORIZED, "A0401"),
            (ErrorCode::NotFound, StatusCode::NOT_FOUND, "A0404"),
            (ErrorCode::Conflict, StatusCode::CONFLICT, "A0409"),
            (ErrorCode::Cancelled, StatusCode::CONFLICT, "A0409"),
            (ErrorCode::Timeout, StatusCode::GATEWAY_TIMEOUT, "A0504"),
            (
                ErrorCode::Internal,
                StatusCode::INTERNAL_SERVER_ERROR,
                "A0500",
            ),
            (
                ErrorCode::InvalidResponse,
                StatusCode::INTERNAL_SERVER_ERROR,
                "A0500",
            ),
            (
                ErrorCode::Unavailable,
                StatusCode::SERVICE_UNAVAILABLE,
                "A0503",
            ),
            (
                ErrorCode::StorageUnavailable,
                StatusCode::SERVICE_UNAVAILABLE,
                "A0503",
            ),
            (
                ErrorCode::StreamBudgetExceeded,
                StatusCode::GATEWAY_TIMEOUT,
                "A0504",
            ),
        ];
        for (code, status, a_code) in cases {
            let (s, a) = map_error_code(code);
            assert_eq!(s, status, "{code:?} status");
            assert_eq!(a, a_code, "{code:?} a-code");
        }
    }

    #[test]
    fn degraded_responses_carry_marker_header() {
        assert!(
            degraded_get_response()
                .headers()
                .contains_key(HEADER_DEGRADED_NAME)
        );
        assert!(
            degraded_other_response()
                .headers()
                .contains_key(HEADER_DEGRADED_NAME)
        );
    }
}
