//! API Key 管理端点（P9）：
//!
//! - `GET    /api/harness/settings/api-keys`         读取脱敏列表
//! - `POST   /api/harness/settings/api-keys`         新增 `{key, tenant?}`
//! - `DELETE /api/harness/settings/api-keys`         按指纹删除 `{id}`
//!
//! 全部要求 `DSH_PLUGIN_ADMIN_TOKEN` 或回环访问；响应走兼容面信封，
//! 永不回显原始 key。与 `DSH_API_KEY`（业务鉴权）职责分离。

use std::net::SocketAddr;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};

use crate::auth::{self, AddApiKeyRequest, RemoveApiKeyRequest};
use crate::compat::{self, envelope};
use crate::router::AppState;

/// `GET /api/harness/settings/api-keys`。
pub async fn list(
    State(state): State<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Some(response) = auth::authorize_admin(&state, &headers, connect.0) {
        return response;
    }
    Json(envelope(state.auth.list())).into_response()
}

/// `POST /api/harness/settings/api-keys`。
pub async fn add(
    State(state): State<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    payload: Result<Json<AddApiKeyRequest>, JsonRejection>,
) -> Response {
    if let Some(response) = auth::authorize_admin(&state, &headers, connect.0) {
        return response;
    }
    let Json(request) = match payload {
        Ok(payload) => payload,
        Err(rejection) => {
            return compat::error_response(
                dsh_types::ErrorCode::InvalidRequest,
                rejection.body_text(),
            );
        }
    };
    match state.auth.add(&request.key, request.tenant.as_deref()) {
        Ok(info) => Json(envelope(info)).into_response(),
        Err(error) => compat::error_response(error.code(), error.message()),
    }
}

/// `DELETE /api/harness/settings/api-keys`。
pub async fn remove(
    State(state): State<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    payload: Result<Json<RemoveApiKeyRequest>, JsonRejection>,
) -> Response {
    if let Some(response) = auth::authorize_admin(&state, &headers, connect.0) {
        return response;
    }
    let Json(request) = match payload {
        Ok(payload) => payload,
        Err(rejection) => {
            return compat::error_response(
                dsh_types::ErrorCode::InvalidRequest,
                rejection.body_text(),
            );
        }
    };
    match state.auth.remove(&request.id) {
        Ok(true) => Json(envelope(serde_json::json!({ "removed": true }))).into_response(),
        Ok(false) => compat::error_response(
            dsh_types::ErrorCode::NotFound,
            format!("api key not found: {}", request.id),
        ),
        Err(error) => compat::error_response(error.code(), error.message()),
    }
}
