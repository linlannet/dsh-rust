//! 连接器账号兼容面（`/api/harness/connectors/**`）。
//!
//! - `GET    /api/harness/connectors/assessments`                                    评估目录
//! - `GET    /api/harness/connectors/accounts`                                       账号状态列表
//! - `GET    /api/harness/connectors/accounts/{connectorId}`                         单账号状态
//! - `POST   /api/harness/connectors/accounts/{connectorId}/connect`                 发起连接/再次授权
//! - `GET    /api/harness/connectors/accounts/{connectorId}/oauth/callback`           OAuth 回调（免鉴权）
//! - `POST   /api/harness/connectors/accounts/{connectorId}/disconnect`              断开
//! - `POST   /api/harness/connectors/accounts/{connectorId}/refresh`                 刷新
//!
//! 响应只含状态、诊断与授权地址，永不包含 accessToken / refreshToken / 授权码；
//! 未配置连接器（`connectors` 为空）时返回 `A0503`。

use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path as AxumPath, Query, State};
use axum::response::{IntoResponse, Response};
use dsh_types::{ConnectorAccountStatus, Error, ErrorCode};
use serde::Deserialize;

use crate::compat::{envelope, error_response};
use crate::router::AppState;

/// OAuth 回调查询参数。
#[derive(Debug, Deserialize)]
pub struct OAuthCallbackQuery {
    /// 一次性授权码。
    pub code: String,
    /// 一次性 state。
    pub state: String,
}

/// `GET /api/harness/connectors/assessments`：评估目录（静态 7 条）。
pub async fn assessments(State(state): State<AppState>) -> Response {
    let Some(connectors) = state.connectors.as_ref() else {
        return unavailable();
    };
    Json(envelope(connectors.assessments())).into_response()
}

/// `GET /api/harness/connectors/accounts`：全部已注册 Provider 的账号状态。
pub async fn accounts(State(state): State<AppState>) -> Response {
    let Some(connectors) = state.connectors.as_ref() else {
        return unavailable();
    };
    Json(envelope(connectors.accounts().await)).into_response()
}

/// `GET /api/harness/connectors/accounts/{connectorId}`：单连接器状态。
pub async fn account(
    State(state): State<AppState>,
    connector: Result<AxumPath<String>, PathRejection>,
) -> Response {
    let Some(connectors) = state.connectors.as_ref() else {
        return unavailable();
    };
    let AxumPath(connector_id) = match connector {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    respond(connectors.account(&connector_id).await)
}

/// `POST /api/harness/connectors/accounts/{connectorId}/connect`。
pub async fn connect(
    State(state): State<AppState>,
    connector: Result<AxumPath<String>, PathRejection>,
) -> Response {
    let Some(connectors) = state.connectors.as_ref() else {
        return unavailable();
    };
    let AxumPath(connector_id) = match connector {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    respond(connectors.connect(&connector_id).await)
}

/// `GET /api/harness/connectors/accounts/{connectorId}/oauth/callback`：匿名回调。
pub async fn oauth_callback(
    State(state): State<AppState>,
    connector: Result<AxumPath<String>, PathRejection>,
    query: Result<Query<OAuthCallbackQuery>, QueryRejection>,
) -> Response {
    let Some(connectors) = state.connectors.as_ref() else {
        return unavailable();
    };
    let AxumPath(connector_id) = match connector {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Query(params) = match query {
        Ok(query) => query,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    respond(
        connectors
            .complete_authorization(&connector_id, &params.code, &params.state)
            .await,
    )
}

/// `POST /api/harness/connectors/accounts/{connectorId}/disconnect`。
pub async fn disconnect(
    State(state): State<AppState>,
    connector: Result<AxumPath<String>, PathRejection>,
) -> Response {
    let Some(connectors) = state.connectors.as_ref() else {
        return unavailable();
    };
    let AxumPath(connector_id) = match connector {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    respond(connectors.disconnect(&connector_id).await)
}

/// `POST /api/harness/connectors/accounts/{connectorId}/refresh`。
pub async fn refresh(
    State(state): State<AppState>,
    connector: Result<AxumPath<String>, PathRejection>,
) -> Response {
    let Some(connectors) = state.connectors.as_ref() else {
        return unavailable();
    };
    let AxumPath(connector_id) = match connector {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    respond(connectors.refresh(&connector_id).await)
}

fn respond(result: Result<ConnectorAccountStatus, Error>) -> Response {
    match result {
        Ok(status) => Json(envelope(status)).into_response(),
        Err(error) => error_response(error.code(), error.message()),
    }
}

fn unavailable() -> Response {
    error_response(
        ErrorCode::Unavailable,
        "connector accounts are not configured on this runtime",
    )
}
