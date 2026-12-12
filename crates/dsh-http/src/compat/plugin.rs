//! 桌面插件动作兼容面：`activate`/`enable`/`disable` 映射到宿主生命周期；
//! `uninstall` 与 `analyze-*` 本版明确返回 `A0400`（仅支持服务端路径安装）。

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use dsh_types::{ErrorCode, PluginId, PluginState, PluginStatus};
use serde::Deserialize;

use crate::auth::Tenant;
use crate::compat::dto::HarnessPlugin;
use crate::compat::{envelope, error_response};
use crate::router::AppState;

/// 插件激活请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivateBody {
    /// 插件标识。
    pub plugin_id: String,
}

/// `GET /api/harness/plugins`：桌面插件页数组形态（0.2.3 起替代 0.2.2 的对象形态）。
///
/// 宿主不可用时返回空数组；管理端鉴权沿用 0.2.2：配置 token 时校验
/// `x-plugin-admin-token`，未配置时仅允许回环访问。
pub async fn list(
    State(state): State<AppState>,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Some(response) = authorize_admin(&state, &headers, connect) {
        return response;
    }
    let plugins = state
        .plugins
        .as_ref()
        .map(|host| host.list().into_iter().map(to_plugin).collect::<Vec<_>>())
        .unwrap_or_default();
    Json(envelope(plugins)).into_response()
}

/// 插件管理鉴权：与 0.2.2 原生端点语义一致，错误改用兼容信封。
fn authorize_admin(
    state: &AppState,
    headers: &HeaderMap,
    connect: ConnectInfo<std::net::SocketAddr>,
) -> Option<Response> {
    match &state.plugin_admin_token {
        Some(expected) => {
            let provided = headers
                .get("x-plugin-admin-token")
                .and_then(|value| value.to_str().ok());
            match provided {
                Some(token) if token == expected => None,
                Some(_) => Some(error_response(
                    ErrorCode::Unauthorized,
                    "invalid plugin admin token",
                )),
                None => Some(error_response(
                    ErrorCode::Unauthorized,
                    "missing x-plugin-admin-token",
                )),
            }
        }
        None => {
            if connect.0.ip().is_loopback() {
                None
            } else {
                Some(error_response(
                    ErrorCode::InvalidRequest,
                    "plugin admin endpoints require loopback access when no token is configured",
                ))
            }
        }
    }
}

/// `POST /api/harness/plugins/activate`：安装后激活指定插件。
pub async fn activate(
    State(state): State<AppState>,
    tenant: Tenant,
    payload: Result<Json<ActivateBody>, JsonRejection>,
) -> Response {
    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    lifecycle_activate(&state, &body.plugin_id, &tenant).await
}

/// `POST /api/harness/plugins/{pluginId}/enable`：等价于激活。
pub async fn enable(
    State(state): State<AppState>,
    tenant: Tenant,
    plugin_id: Result<Path<PluginId>, PathRejection>,
) -> Response {
    let Path(plugin_id) = match plugin_id {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    lifecycle_activate(&state, plugin_id.as_str(), &tenant).await
}

/// `POST /api/harness/plugins/{pluginId}/disable`：等价于停用。
pub async fn disable(
    State(state): State<AppState>,
    tenant: Tenant,
    plugin_id: Result<Path<PluginId>, PathRejection>,
) -> Response {
    let Path(plugin_id) = match plugin_id {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Some(host) = state.plugins.as_ref() else {
        return error_response(ErrorCode::Unavailable, "plugin host is not enabled");
    };
    match host.deactivate(&plugin_id).await {
        Ok(status) => {
            record_lifecycle(&state, "deactivated", &plugin_id, &tenant).await;
            Json(envelope(to_plugin(status))).into_response()
        }
        Err(error) => error_response(error.code(), error.message()),
    }
}

/// `POST /api/harness/plugins/{pluginId}/reload`：单插件热重载。
pub async fn reload(
    State(state): State<AppState>,
    tenant: Tenant,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    plugin_id: Result<Path<PluginId>, PathRejection>,
) -> Response {
    if let Some(response) = authorize_admin(&state, &headers, connect) {
        return response;
    }
    let Path(plugin_id) = match plugin_id {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Some(host) = state.plugins.as_ref() else {
        return error_response(ErrorCode::Unavailable, "plugin host is not enabled");
    };
    match host.reload(&plugin_id).await {
        Ok(status) => {
            record_lifecycle(&state, "reloaded", &plugin_id, &tenant).await;
            Json(envelope(to_plugin(status))).into_response()
        }
        Err(error) => error_response(error.code(), error.message()),
    }
}

/// `POST /api/harness/plugins/{pluginId}/uninstall`：本版不支持卸载。
pub async fn uninstall() -> Response {
    error_response(
        ErrorCode::InvalidRequest,
        "此版本不支持卸载插件；请使用 disable 停用，或重启服务后移除插件源",
    )
}

/// `POST /api/harness/plugins/analyze-jar`：本版不支持上传分析。
pub async fn analyze() -> Response {
    error_response(
        ErrorCode::InvalidRequest,
        "此版本不支持上传 JAR 分析；仅支持服务端路径安装（sourcePath 必须位于 DSH_PLUGIN_ROOT 内）",
    )
}

async fn lifecycle_activate(state: &AppState, plugin_id: &str, tenant: &Tenant) -> Response {
    let plugin_id = match PluginId::parse(plugin_id.trim()) {
        Ok(plugin_id) => plugin_id,
        Err(error) => {
            return error_response(
                ErrorCode::InvalidRequest,
                format!("invalid pluginId: {error}"),
            );
        }
    };
    let Some(host) = state.plugins.as_ref() else {
        return error_response(ErrorCode::Unavailable, "plugin host is not enabled");
    };
    match host.activate(&plugin_id).await {
        Ok(status) => {
            record_lifecycle(state, "activated", &plugin_id, tenant).await;
            Json(envelope(to_plugin(status))).into_response()
        }
        Err(error) => error_response(error.code(), error.message()),
    }
}

/// 记录插件生命周期事件；失败只告警，不影响主流程。
async fn record_lifecycle(state: &AppState, action: &str, plugin_id: &PluginId, tenant: &Tenant) {
    if let Err(error) = state
        .service
        .record_plugin_event(action, plugin_id.as_str(), tenant.0.as_ref())
        .await
    {
        tracing::warn!(
            target: "dsh_http",
            plugin = %plugin_id,
            action,
            "write plugin lifecycle event failed: {error}"
        );
    }
}

/// 宿主状态 → 桌面插件状态：`installed→REGISTERED, active→ACTIVE, inactive→DISABLED, failed→FAILED`。
fn to_plugin(status: PluginStatus) -> HarnessPlugin {
    let state = match status.state {
        PluginState::Installed => "REGISTERED",
        PluginState::Active => "ACTIVE",
        PluginState::Inactive => "DISABLED",
        PluginState::Failed => "FAILED",
    };
    HarnessPlugin {
        plugin_id: status.plugin_id.as_str().to_owned(),
        display_name: None,
        plugin_version: Some(status.version),
        status: Some(state.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_lifecycle_states_to_desktop_codes() {
        for (from, expected) in [
            (PluginState::Installed, "REGISTERED"),
            (PluginState::Active, "ACTIVE"),
            (PluginState::Inactive, "DISABLED"),
            (PluginState::Failed, "FAILED"),
        ] {
            let status = PluginStatus {
                plugin_id: PluginId::parse("sample").expect("id"),
                state: from,
                version: "0.1.0".to_owned(),
                tools: 0,
            };
            assert_eq!(to_plugin(status).status.as_deref(), Some(expected));
        }
    }
}
