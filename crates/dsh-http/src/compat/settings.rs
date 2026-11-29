//! T1 设置面：工作区 CRUD（`/api/agent/workspaces`）与模型设置只读（`/api/harness/settings/**`）。
//!
//! 工作区以配置的工作区根为白名单：只允许单段名称，任何路径分隔符或 `..` 一律
//! `A0400`；模型配置仍由启动环境决定，本版写操作返回 `A0400` 并提示重启。

use std::path::{Path, PathBuf};

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path as AxumPath, State};
use axum::response::{IntoResponse, Response};
use dsh_types::ErrorCode;
use serde::Deserialize;

use crate::compat::dto::{ModelSetting, WorkspaceEntry};
use crate::compat::{envelope, error_response};
use crate::router::AppState;

/// 工作区创建/重命名请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceBody {
    /// 工作区名称（单段目录名）。
    pub name: String,
}

/// `GET /api/agent/workspaces`：列出工作区根下的一级目录。
pub async fn list_workspaces(State(state): State<AppState>) -> Response {
    match list_entries(state.workspace_root.as_deref()) {
        Ok(entries) => Json(envelope(entries)).into_response(),
        Err(error) => error_response(ErrorCode::InvalidRequest, error),
    }
}

/// `POST /api/agent/workspaces`：在根下创建目录并返回最新列表。
pub async fn create_workspace(
    State(state): State<AppState>,
    payload: Result<Json<WorkspaceBody>, JsonRejection>,
) -> Response {
    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Some(root) = state.workspace_root.as_deref() else {
        return error_response(
            ErrorCode::InvalidRequest,
            "workspace root is not configured",
        );
    };
    let dir = match resolve_dir(root, &body.name) {
        Ok(dir) => dir,
        Err(error) => return error_response(ErrorCode::InvalidRequest, error),
    };
    if dir.exists() {
        return error_response(
            ErrorCode::Conflict,
            format!("workspace already exists: {}", body.name.trim()),
        );
    }
    if let Err(error) = std::fs::create_dir(&dir) {
        return error_response(
            ErrorCode::Internal,
            format!("create workspace failed: {error}"),
        );
    }
    match list_entries(Some(root)) {
        Ok(entries) => Json(envelope(entries)).into_response(),
        Err(error) => error_response(ErrorCode::Internal, error),
    }
}

/// `PATCH /api/agent/workspaces/{name}`：重命名目录并返回最新列表。
pub async fn rename_workspace(
    State(state): State<AppState>,
    name: Result<AxumPath<String>, PathRejection>,
    payload: Result<Json<WorkspaceBody>, JsonRejection>,
) -> Response {
    let AxumPath(old_name) = match name {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Some(root) = state.workspace_root.as_deref() else {
        return error_response(
            ErrorCode::InvalidRequest,
            "workspace root is not configured",
        );
    };
    let from = match resolve_dir(root, &old_name) {
        Ok(dir) => dir,
        Err(error) => return error_response(ErrorCode::InvalidRequest, error),
    };
    let to = match resolve_dir(root, &body.name) {
        Ok(dir) => dir,
        Err(error) => return error_response(ErrorCode::InvalidRequest, error),
    };
    if !from.is_dir() {
        return error_response(
            ErrorCode::NotFound,
            format!("workspace not found: {}", old_name.trim()),
        );
    }
    if to.exists() {
        return error_response(
            ErrorCode::Conflict,
            format!("workspace already exists: {}", body.name.trim()),
        );
    }
    if let Err(error) = std::fs::rename(&from, &to) {
        return error_response(
            ErrorCode::Internal,
            format!("rename workspace failed: {error}"),
        );
    }
    match list_entries(Some(root)) {
        Ok(entries) => Json(envelope(entries)).into_response(),
        Err(error) => error_response(ErrorCode::Internal, error),
    }
}

/// `DELETE /api/agent/workspaces/{name}`：删除空目录并返回最新列表。
pub async fn delete_workspace(
    State(state): State<AppState>,
    name: Result<AxumPath<String>, PathRejection>,
) -> Response {
    let AxumPath(name) = match name {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Some(root) = state.workspace_root.as_deref() else {
        return error_response(
            ErrorCode::InvalidRequest,
            "workspace root is not configured",
        );
    };
    let dir = match resolve_dir(root, &name) {
        Ok(dir) => dir,
        Err(error) => return error_response(ErrorCode::InvalidRequest, error),
    };
    if !dir.is_dir() {
        return error_response(
            ErrorCode::NotFound,
            format!("workspace not found: {}", name.trim()),
        );
    }
    // 只删空目录：非空工作区先返回冲突，避免误删用户文件。
    if let Err(error) = std::fs::remove_dir(&dir) {
        return error_response(
            ErrorCode::Conflict,
            format!("workspace is not empty or cannot be removed: {error}"),
        );
    }
    match list_entries(Some(root)) {
        Ok(entries) => Json(envelope(entries)).into_response(),
        Err(error) => error_response(ErrorCode::Internal, error),
    }
}

/// `GET /api/harness/settings/models`：只读列出当前生效模型。
pub async fn list_models(State(state): State<AppState>) -> Response {
    Json(envelope(model_settings(&state))).into_response()
}

/// `GET /api/harness/runtime/models`：桌面可用模型列表（与 settings 同源）。
pub async fn runtime_models(State(state): State<AppState>) -> Response {
    Json(envelope(model_settings(&state))).into_response()
}

/// `GET /api/harness/channels/presets`：本版无渠道预设。
pub async fn channel_presets() -> Response {
    Json(envelope(Vec::<serde_json::Value>::new())).into_response()
}

/// 模型写操作：本版以 `A0400` 提示需通过启动环境/重启切换。
pub async fn model_write_rejected() -> Response {
    error_response(
        ErrorCode::InvalidRequest,
        "此版本不支持运行时修改模型配置；请通过 DSH_MODEL/DEEPSEEK_API_KEY 启动环境配置并重启服务",
    )
}

fn model_settings(state: &AppState) -> Vec<ModelSetting> {
    let name = state.service.model_name();
    let display = match name {
        "fake" => "Fake Model",
        "deepseek" => "DeepSeek",
        other => other,
    };
    vec![ModelSetting {
        channel_code: Some("default".to_owned()),
        display_name: Some(display.to_owned()),
        model_code: Some(name.to_owned()),
        enabled: Some(true),
        active: Some(true),
        ..Default::default()
    }]
}

/// 列出工作区根下的一级目录；根缺失时返回空列表。
fn list_entries(root: Option<&Path>) -> Result<Vec<WorkspaceEntry>, String> {
    let Some(root) = root else {
        return Ok(Vec::new());
    };
    let read = match std::fs::read_dir(root) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("read workspace root failed: {error}")),
    };
    let mut entries = Vec::new();
    for entry in read.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        entries.push(WorkspaceEntry {
            name,
            path: path.display().to_string(),
            local: Some(true),
            parent_path: None,
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

/// 解析工作区目录：拒绝空名、`.`/`..`、路径分隔符与绝对路径。
fn resolve_dir(root: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("workspace name must not be empty".to_owned());
    }
    if name == "." || name == ".." {
        return Err("workspace name must not be a relative path segment".to_owned());
    }
    if name.contains(['/', '\\', ':']) {
        return Err("workspace name must be a single path segment".to_owned());
    }
    Ok(root.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_rejects_path_escape() {
        let root = Path::new("/tmp/root");
        for name in ["", ".", "..", "a/b", "a\\b", "C:evil"] {
            assert!(resolve_dir(root, name).is_err(), "{name} 应被拒绝");
        }
        assert_eq!(
            resolve_dir(root, "demo").expect("valid"),
            PathBuf::from("/tmp/root/demo")
        );
    }
}
