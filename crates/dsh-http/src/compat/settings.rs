//! T1 设置面：工作区 CRUD（`/api/agent/workspaces`）与模型设置（`/api/harness/settings/**`）。
//!
//! 工作区以配置的工作区根为白名单：只允许单段名称，任何路径分隔符或 `..` 一律
//! `A0400`；模型渠道支持运行时保存/启用/删除与上游模型发现，配置落盘由用例层负责。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path as AxumPath, State};
use axum::response::{IntoResponse, Response};
use dsh_case::SaveModelInput;
use dsh_domain::DiscoveryRequest;
use dsh_types::{Error, ErrorCode};
use serde::Deserialize;

use crate::compat::dto::{
    ActivateModelSettingRequest, DiscoverModelsRequest, ModelSetting, SaveModelSettingRequest,
    WorkspaceEntry,
};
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

/// `GET /api/harness/settings/models`：列出全部模型渠道。
pub async fn list_models(State(state): State<AppState>) -> Response {
    let Some(models) = state.models.as_deref() else {
        return error_response(ErrorCode::Unavailable, "模型运行时未启用");
    };
    let active = models.active_code();
    let items: Vec<ModelSetting> = models
        .list()
        .iter()
        .map(|channel| {
            let is_active = active.as_deref() == Some(channel.channel_code.as_str());
            ModelSetting::from_channel(channel, is_active)
        })
        .collect();
    Json(envelope(items)).into_response()
}

/// `GET /api/harness/runtime/models`：仅启用且 `modelCode` 非空的渠道，不含 key/baseUrl。
pub async fn runtime_models(State(state): State<AppState>) -> Response {
    let Some(models) = state.models.as_deref() else {
        return error_response(ErrorCode::Unavailable, "模型运行时未启用");
    };
    let active = models.active_code();
    let items: Vec<ModelSetting> = models
        .available()
        .iter()
        .map(|channel| {
            let is_active = active.as_deref() == Some(channel.channel_code.as_str());
            ModelSetting::available(channel, is_active)
        })
        .collect();
    Json(envelope(items)).into_response()
}

/// `GET /api/harness/channels/presets`：本版无渠道预设。
pub async fn channel_presets() -> Response {
    Json(envelope(Vec::<serde_json::Value>::new())).into_response()
}

/// `POST /api/harness/settings/models`：新增或更新渠道并返回保存结果。
pub async fn save_model_setting(
    State(state): State<AppState>,
    payload: Result<Json<SaveModelSettingRequest>, JsonRejection>,
) -> Response {
    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Some(models) = state.models.clone() else {
        return error_response(ErrorCode::Unavailable, "模型运行时未启用");
    };
    let input = SaveModelInput {
        channel_code: body.channel_code,
        display_name: body.display_name,
        provider_code: body.provider_code,
        model_code: body.model_code,
        base_url: body.base_url,
        api_key_ref: body.api_key_ref,
        protocol: body.protocol,
        enabled: body.enabled,
    };
    let task = Arc::clone(&models);
    match run_model_task(move || task.save(input)).await {
        Ok(channel) => {
            let is_active = models.active_code().as_deref() == Some(channel.channel_code.as_str());
            Json(envelope(ModelSetting::from_channel(&channel, is_active))).into_response()
        }
        Err(error) => error_response(error.code(), error.message()),
    }
}

/// `POST /api/harness/settings/models/active`：切换当前生效渠道。
pub async fn activate_model_setting(
    State(state): State<AppState>,
    payload: Result<Json<ActivateModelSettingRequest>, JsonRejection>,
) -> Response {
    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Some(models) = state.models.clone() else {
        return error_response(ErrorCode::Unavailable, "模型运行时未启用");
    };
    let channel_code = body.channel_code;
    let task = Arc::clone(&models);
    let target = channel_code.clone();
    match run_model_task(move || task.activate(&target)).await {
        Ok(channel) => {
            let is_active = models.active_code().as_deref() == Some(channel.channel_code.as_str());
            Json(envelope(ModelSetting::from_channel(&channel, is_active))).into_response()
        }
        Err(error) => error_response(error.code(), error.message()),
    }
}

/// `DELETE /api/harness/settings/models/{channelCode}`：删除渠道（不存在按幂等成功）。
pub async fn delete_model_setting(
    State(state): State<AppState>,
    channel_code: Result<AxumPath<String>, PathRejection>,
) -> Response {
    let AxumPath(channel_code) = match channel_code {
        Ok(path) => path,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Some(models) = state.models.clone() else {
        return error_response(ErrorCode::Unavailable, "模型运行时未启用");
    };
    let task = Arc::clone(&models);
    match run_model_task(move || task.delete(&channel_code)).await {
        Ok(()) => Json(envelope(())).into_response(),
        Err(error) => error_response(error.code(), error.message()),
    }
}

/// `POST /api/harness/settings/models/discover`：代理上游模型列表并返回编码数组。
pub async fn discover_models(
    State(state): State<AppState>,
    payload: Result<Json<DiscoverModelsRequest>, JsonRejection>,
) -> Response {
    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(rejection) => return error_response(ErrorCode::InvalidRequest, rejection.body_text()),
    };
    let Some(discovery) = state.discovery.clone() else {
        return error_response(ErrorCode::Unavailable, "模型发现未启用");
    };
    let request = DiscoveryRequest {
        base_url: body.base_url,
        api_key_ref: body.api_key_ref.filter(|value| !value.trim().is_empty()),
        protocol: body.protocol.unwrap_or_default(),
    };
    match discovery.discover(request).await {
        Ok(models) => Json(envelope(models)).into_response(),
        Err(error) => error_response(error.code(), error.message()),
    }
}

/// 在阻塞线程池执行同步模型写操作（落盘 + 内存提交）。
async fn run_model_task<T, F>(task: F) -> Result<T, Error>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, Error> + Send + 'static,
{
    match tokio::task::spawn_blocking(task).await {
        Ok(result) => result,
        Err(error) => Err(Error::new(
            ErrorCode::Internal,
            format!("模型任务执行失败: {error}"),
        )),
    }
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
