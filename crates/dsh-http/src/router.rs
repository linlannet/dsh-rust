//! Axum 路由与处理器。

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, patch, post};
use axum::{Json, Router};
use dsh_case::{
    AgentService, CollectSink, ConnectorAccounts, EventSink, ModelRuntime, RunRequest,
    ToolPolicyRuntime,
};
use dsh_domain::{ModelDiscovery, RunEvent};
use dsh_plugin_host::{InstallRequest, PluginHostService, RuntimeType};
use dsh_types::{AgentId, ContentBlock, PluginId, PluginStatus, RunId, ToolPolicy};

use crate::auth::{AuthConfig, Tenant};
use crate::compat;
use crate::compat::dto::DesktopStreamRequest;
use crate::dto::{
    AgentCancelRequest, AgentCancelResponse, AgentMessageRequest, AgentMessageResponse,
    HealthResponse, PluginInstallRequest, SessionEventsQuery, SessionEventsResponse,
};
use crate::error::HttpError;
use crate::sse;
use crate::trace::new_trace_id;

/// 回放分页默认条数。
const EVENTS_DEFAULT_LIMIT: i64 = 200;
/// 回放分页上限。
const EVENTS_MAX_LIMIT: i64 = 1000;

/// 路由共享状态。
#[derive(Clone)]
pub struct AppState {
    /// 运行服务。
    pub service: Arc<AgentService>,
    /// 单 run SSE 字节预算。
    pub stream_budget_bytes: usize,
    /// 插件宿主服务；为 `None` 表示未启用插件宿主。
    pub plugins: Option<Arc<PluginHostService>>,
    /// 管理端点 token；为 `None` 时仅允许回环地址访问。
    pub plugin_admin_token: Option<String>,
    /// API Key 鉴权与租户映射；空配置表示未启用鉴权（向后兼容 0.2.2）。
    pub auth: AuthConfig,
    /// 缺省租户（`DSH_DEFAULT_TENANT`），用于无租户上报的请求。
    pub default_tenant: dsh_types::TenantId,
    /// CORS 允许的 Origin 白名单；为空表示回显任意 Origin（本机桌面场景）。
    pub cors_origins: Vec<String>,
    /// 兼容面严格模式：未实现端点返回 404 而非降级响应。
    pub compat_strict: bool,
    /// 运行中的 `agentId → runId` 映射，供桌面按 agentId 取消。
    pub agent_runs: Arc<Mutex<HashMap<String, String>>>,
    /// 工作区根目录；`None` 表示未配置，工作区列表返回空、写操作 A0400。
    pub workspace_root: Option<PathBuf>,
    /// 运行期工具策略；`None` 表示未启用策略判定与审批。
    pub policy: Option<Arc<ToolPolicyRuntime>>,
    /// 运行期模型设置；`None` 表示未启用，模型端点返回 `A0503`。
    pub models: Option<Arc<ModelRuntime>>,
    /// 上游模型发现；与 `models` 一并注入。
    pub discovery: Option<Arc<dyn ModelDiscovery>>,
    /// 连接器账号用例；`None` 表示未装配连接器，端点返回 `A0503`。
    pub connectors: Option<Arc<ConnectorAccounts>>,
}

impl AppState {
    /// 构造状态，预算取默认值，不启用插件宿主。
    pub fn new(service: Arc<AgentService>) -> Self {
        Self {
            service,
            stream_budget_bytes: sse::DEFAULT_STREAM_BUDGET_BYTES,
            plugins: None,
            plugin_admin_token: None,
            auth: AuthConfig::default(),
            default_tenant: dsh_types::TenantId::parse("default")
                .expect("default tenant id is valid"),
            cors_origins: Vec::new(),
            compat_strict: false,
            agent_runs: Arc::new(Mutex::new(HashMap::new())),
            workspace_root: None,
            policy: None,
            models: None,
            discovery: None,
            connectors: None,
        }
    }

    /// 覆盖单 run SSE 字节预算。
    pub fn with_stream_budget(mut self, bytes: usize) -> Self {
        self.stream_budget_bytes = bytes;
        self
    }

    /// 启用插件宿主并配置管理 token（空字符串视为未配置）。
    pub fn with_plugins(
        mut self,
        plugins: Arc<PluginHostService>,
        admin_token: Option<String>,
    ) -> Self {
        self.plugins = Some(plugins);
        self.plugin_admin_token = admin_token.filter(|token| !token.trim().is_empty());
        self
    }

    /// 配置 API Key 鉴权与多租户映射。
    pub fn with_auth(mut self, auth: AuthConfig) -> Self {
        self.auth = auth;
        self
    }

    /// 配置缺省租户（`DSH_DEFAULT_TENANT`）。
    pub fn with_default_tenant(mut self, tenant: dsh_types::TenantId) -> Self {
        self.default_tenant = tenant;
        self
    }

    /// 配置 CORS 允许的 Origin 白名单（运行时已将逗号分隔列表拆分为数组）。
    pub fn with_cors_origins(mut self, origins: Vec<String>) -> Self {
        self.cors_origins = origins;
        self
    }

    /// 开启兼容面严格模式（未实现端点返回 404 而非降级响应）。
    pub fn with_compat_strict(mut self, strict: bool) -> Self {
        self.compat_strict = strict;
        self
    }

    /// 配置工作区根（T1 工作区 CRUD 的白名单根）。
    pub fn with_workspace_root(mut self, root: PathBuf) -> Self {
        self.workspace_root = Some(root);
        self
    }

    /// 注入运行期工具策略。
    pub fn with_tool_policy(mut self, policy: Arc<ToolPolicyRuntime>) -> Self {
        self.policy = Some(policy);
        self
    }

    /// 注入运行期模型设置与上游模型发现。
    pub fn with_models(
        mut self,
        models: Arc<ModelRuntime>,
        discovery: Arc<dyn ModelDiscovery>,
    ) -> Self {
        self.models = Some(models);
        self.discovery = Some(discovery);
        self
    }

    /// 注入连接器账号用例。
    pub fn with_connectors(mut self, connectors: Arc<ConnectorAccounts>) -> Self {
        self.connectors = Some(connectors);
        self
    }

    /// 判断给定 Origin 是否允许回显：白名单为空时允许任意 Origin。
    pub fn cors_allowed(&self, origin: &str) -> bool {
        self.cors_origins.is_empty() || self.cors_origins.iter().any(|o| o == origin)
    }
}

/// 构建路由。
///
/// 中间件层顺序（后注册的在外层、先执行）：
/// `cors`（最外层，OPTIONS 预检不进鉴权）→ `require_auth`（注入租户上下文）→ 处理器。
pub fn build_router(state: AppState) -> Router {
    let auth_state = state.clone();
    let cors_state = state.clone();
    Router::new()
        .route(crate::routes::HEALTH, get(health))
        .route(crate::routes::AGENT_MESSAGE, post(message))
        .route(crate::routes::AGENT_STREAM, post(stream))
        .route(crate::routes::AGENT_CANCEL, post(cancel))
        .route(crate::routes::SESSIONS_EVENTS, get(session_events))
        .route(
            crate::routes::SESSION_EXPORT,
            get(crate::audit::export_session),
        )
        .route(
            crate::routes::AUDIT_SESSIONS,
            get(crate::audit::audit_sessions),
        )
        .route(crate::routes::PLUGIN_INSTALL, post(plugin_install))
        .route(crate::routes::PLUGIN_LIST, get(compat::plugin::list))
        .route(crate::routes::PLUGIN_DEACTIVATE, post(plugin_deactivate))
        .route(crate::routes::CONFIG_EFFECTIVE, get(config_effective))
        .route(crate::routes::DESKTOP_SESSIONS, get(desktop_sessions))
        .route(crate::routes::DESKTOP_MESSAGES, get(desktop_messages))
        .route(
            crate::routes::AGENT_CANCEL_BY_ID,
            post(desktop_cancel_agent),
        )
        .route(
            crate::routes::WORKSPACES,
            get(compat::settings::list_workspaces).post(compat::settings::create_workspace),
        )
        .route(
            crate::routes::WORKSPACE_ITEM,
            patch(compat::settings::rename_workspace).delete(compat::settings::delete_workspace),
        )
        .route(
            crate::routes::SETTINGS_MODELS,
            get(compat::settings::list_models).post(compat::settings::save_model_setting),
        )
        .route(
            crate::routes::SETTINGS_MODELS_ACTIVE,
            post(compat::settings::activate_model_setting),
        )
        .route(
            crate::routes::SETTINGS_MODELS_DISCOVER,
            post(compat::settings::discover_models),
        )
        .route(
            crate::routes::SETTINGS_MODEL_ITEM,
            delete(compat::settings::delete_model_setting),
        )
        .route(
            crate::routes::RUNTIME_MODELS,
            get(compat::settings::runtime_models),
        )
        .route(
            crate::routes::CHANNELS_PRESETS,
            get(compat::settings::channel_presets),
        )
        .route(
            crate::routes::APPROVALS_PENDING,
            get(compat::approval::pending),
        )
        .route(
            crate::routes::APPROVAL_RESOLVE,
            post(compat::approval::resolve),
        )
        .route(
            crate::routes::APPROVAL_APPROVE,
            post(compat::approval::approve),
        )
        .route(
            crate::routes::APPROVAL_REJECT,
            post(compat::approval::reject),
        )
        .route(
            crate::routes::SETTINGS_POLICIES,
            get(get_policies).put(put_policies),
        )
        .route(
            crate::routes::SETTINGS_API_KEYS,
            get(compat::api_keys::list)
                .post(compat::api_keys::add)
                .delete(compat::api_keys::remove),
        )
        .route(
            crate::routes::QUESTIONS_PENDING,
            get(compat::question::pending),
        )
        .route(
            crate::routes::QUESTIONS_ANSWER,
            post(compat::question::answer),
        )
        .route(
            crate::routes::QUESTIONS_ANSWER_DESIGN,
            post(compat::question::answer),
        )
        .route(crate::routes::QUESTIONS_SKIP, post(compat::question::skip))
        .route(
            crate::routes::PLUGIN_ACTIVATE,
            post(compat::plugin::activate),
        )
        .route(crate::routes::PLUGIN_ENABLE, post(compat::plugin::enable))
        .route(crate::routes::PLUGIN_DISABLE, post(compat::plugin::disable))
        .route(crate::routes::PLUGIN_RELOAD, post(compat::plugin::reload))
        .route(
            crate::routes::PLUGIN_UNINSTALL,
            post(compat::plugin::uninstall),
        )
        .route(
            crate::routes::PLUGIN_ANALYZE_JAR,
            post(compat::plugin::analyze),
        )
        .route(
            crate::routes::PLUGIN_ANALYZE_MAVEN,
            post(compat::plugin::analyze),
        )
        .route(
            crate::routes::CONNECTOR_ASSESSMENTS,
            get(compat::connector::assessments),
        )
        .route(
            crate::routes::CONNECTOR_ACCOUNTS,
            get(compat::connector::accounts),
        )
        .route(
            crate::routes::CONNECTOR_ACCOUNT,
            get(compat::connector::account),
        )
        .route(
            crate::routes::CONNECTOR_CONNECT,
            post(compat::connector::connect),
        )
        .route(
            crate::routes::CONNECTOR_OAUTH_CALLBACK,
            get(compat::connector::oauth_callback),
        )
        .route(
            crate::routes::CONNECTOR_DISCONNECT,
            post(compat::connector::disconnect),
        )
        .route(
            crate::routes::CONNECTOR_REFRESH,
            post(compat::connector::refresh),
        )
        .route(crate::routes::HARNESS_FALLBACK, any(compat_degraded))
        .with_state(state)
        .layer(middleware::from_fn_with_state(
            auth_state,
            crate::auth::require_auth,
        ))
        .layer(middleware::from_fn_with_state(
            cors_state,
            crate::cors::cors,
        ))
}

async fn health(State(_state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        contract_version: dsh_types::CONTRACT_VERSION,
    })
}

/// 桌面端有效配置：`readHealth` 轮询目标，仅需 HTTP 200 与信封 `code="00000"`。
async fn config_effective(State(_state): State<AppState>) -> impl IntoResponse {
    let data = compat::ConfigEffective {
        version: env!("CARGO_PKG_VERSION").to_string(),
        contract_version: dsh_types::CONTRACT_VERSION.to_string(),
        runtime: compat::RUNTIME_NAME,
        capabilities: vec!["desktop_compat"],
    };
    (StatusCode::OK, Json(compat::envelope(data)))
}

/// 兼容面兜底：未实现的 `/api/harness/**` 路径返回降级响应；严格模式返回 404。
async fn compat_degraded(
    State(state): State<AppState>,
    request: axum::extract::Request,
) -> Response {
    if state.compat_strict {
        return compat::strict_not_found_response();
    }
    tracing::warn!(
        path = %request.uri().path(),
        method = %request.method(),
        "compat endpoint not implemented, returning degraded response"
    );
    if request.method() == Method::GET {
        compat::degraded_get_response()
    } else {
        compat::degraded_other_response()
    }
}

/// `GET /api/harness/settings/policies`：读取当前工具策略。
async fn get_policies(State(state): State<AppState>) -> Response {
    match &state.policy {
        Some(policy) => Json(compat::envelope(policy.snapshot())).into_response(),
        None => Json(compat::envelope(ToolPolicy::default())).into_response(),
    }
}

/// `PUT /api/harness/settings/policies`：替换运行期工具策略（需管理 token 或回环）。
async fn put_policies(
    State(state): State<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    payload: Result<Json<ToolPolicy>, JsonRejection>,
) -> Response {
    let trace_id = new_trace_id();
    if let Err(error) = authorize_admin(&state, &headers, connect, &trace_id) {
        return error.into_response();
    }
    let Some(policy) = &state.policy else {
        return compat::error_response(
            dsh_types::ErrorCode::Unavailable,
            "tool policy runtime is not enabled",
        );
    };
    let Json(next) = match payload {
        Ok(payload) => payload,
        Err(rejection) => {
            return compat::error_response(
                dsh_types::ErrorCode::InvalidRequest,
                rejection.body_text(),
            );
        }
    };
    policy.replace(next.clone());
    Json(compat::envelope(next)).into_response()
}

/// 桌面会话列表（`GET /api/harness/console/sessions`）。
async fn desktop_sessions(
    state: State<AppState>,
    tenant: Tenant,
    query: Result<Query<compat::desktop::SessionsQuery>, QueryRejection>,
) -> Response {
    compat::desktop::sessions(state, tenant, query).await
}

/// 桌面会话历史消息（`GET /api/harness/console/sessions/{id}/messages`）。
async fn desktop_messages(
    state: State<AppState>,
    tenant: Tenant,
    session_id: Result<Path<dsh_types::SessionId>, PathRejection>,
) -> Response {
    compat::desktop::messages(state, tenant, session_id).await
}

/// 桌面按 agentId 取消当前运行（`POST /api/agent/{agentId}/cancel`）。
async fn desktop_cancel_agent(
    State(state): State<AppState>,
    Tenant(tenant): Tenant,
    agent_id: Result<Path<AgentId>, PathRejection>,
) -> Response {
    let Path(agent_id) = match agent_id {
        Ok(path) => path,
        Err(rejection) => {
            return compat::error_response(
                dsh_types::ErrorCode::InvalidRequest,
                rejection.body_text(),
            );
        }
    };
    let run_id = state
        .agent_runs
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(agent_id.as_str())
        .cloned();
    let Some(run_id) = run_id else {
        return compat::error_response(
            dsh_types::ErrorCode::NotFound,
            format!("no running agent: {agent_id}"),
        );
    };
    let run_id = match RunId::parse(run_id) {
        Ok(run_id) => run_id,
        Err(error) => {
            return compat::error_response(
                dsh_types::ErrorCode::Internal,
                format!("invalid run id: {error}"),
            );
        }
    };
    match state
        .service
        .cancel(Some(&run_id), &agent_id, tenant.as_ref())
        .await
    {
        Ok(status) => Json(compat::envelope(serde_json::json!({
            "agentId": agent_id.as_str(),
            "runId": run_id.as_str(),
            "status": status.as_str(),
        })))
        .into_response(),
        Err(error) => compat::error_response(error.code(), error.message()),
    }
}

async fn message(
    State(state): State<AppState>,
    Tenant(tenant): Tenant,
    payload: Result<Json<AgentMessageRequest>, JsonRejection>,
) -> Result<Json<AgentMessageResponse>, HttpError> {
    let trace_id = new_trace_id();
    let Json(request) = payload.map_err(|rejection| {
        HttpError::from(dsh_types::Error::new(
            dsh_types::ErrorCode::InvalidRequest,
            rejection.body_text(),
        ))
        .with_trace(Some(trace_id.clone()))
    })?;
    let sink = CollectSink::default();
    let run_request = RunRequest::with_content(
        request.agent_id.clone(),
        request.session_id.clone(),
        request.content.clone(),
    )
    .with_tenant(tenant);
    let outcome = state
        .service
        .run(run_request, &sink, Some(trace_id.clone()))
        .await
        .map_err(|error| HttpError::from(error).with_trace(Some(trace_id.clone())))?;
    if let Some(error) = outcome.error.clone() {
        return Err(HttpError::from(error).with_trace(Some(trace_id)));
    }
    Ok(Json(AgentMessageResponse::from_outcome(
        &request.agent_id,
        outcome,
    )))
}

async fn stream(
    State(state): State<AppState>,
    Tenant(tenant): Tenant,
    payload: Result<Json<serde_json::Value>, JsonRejection>,
) -> Response {
    let trace_id = new_trace_id();
    let value = match payload {
        Ok(Json(value)) => value,
        Err(rejection) => {
            return HttpError::from(dsh_types::Error::new(
                dsh_types::ErrorCode::InvalidRequest,
                rejection.body_text(),
            ))
            .with_trace(Some(trace_id))
            .into_response();
        }
    };

    // 分流：含 `message`（字符串）→ 桌面形态；否则按原生 `content` 数组解析。
    if value.get("message").is_some() {
        let request: DesktopStreamRequest = match serde_json::from_value(value) {
            Ok(request) => request,
            Err(error) => {
                return compat::error_response(
                    dsh_types::ErrorCode::InvalidRequest,
                    format!("invalid desktop stream request: {error}"),
                );
            }
        };
        return desktop_stream(state, tenant, request).await;
    }

    let request: AgentMessageRequest = match serde_json::from_value(value) {
        Ok(request) => request,
        Err(error) => {
            return HttpError::from(dsh_types::Error::new(
                dsh_types::ErrorCode::InvalidRequest,
                format!("invalid stream request: {error}"),
            ))
            .with_trace(Some(trace_id))
            .into_response();
        }
    };
    native_stream(state, tenant, request, trace_id).await
}

/// 原生 SSE：保持 0.2.2 的 `sse::encode` 契约。
async fn native_stream(
    state: AppState,
    tenant: Option<dsh_types::TenantId>,
    request: AgentMessageRequest,
    trace_id: String,
) -> Response {
    let run_request = RunRequest::with_content(
        request.agent_id.clone(),
        request.session_id.clone(),
        request.content.clone(),
    )
    .with_tenant(tenant);
    let (sink, receiver) = sse::channel();
    let service = Arc::clone(&state.service);
    let trace_for_task = trace_id.clone();
    tokio::spawn(async move {
        if let Err(error) = service
            .run(run_request, &sink, Some(trace_for_task.clone()))
            .await
        {
            sink.emit(RunEvent::Error {
                error,
                trace_id: Some(trace_for_task),
            });
        }
    });
    sse::sse_response_with_budget(receiver, state.stream_budget_bytes).into_response()
}

/// 桌面 SSE：`meta/chunk/step_break/tool_result/done/error`，并登记 agentId → runId。
async fn desktop_stream(
    state: AppState,
    tenant: Option<dsh_types::TenantId>,
    request: DesktopStreamRequest,
) -> Response {
    let agent_id = request.agent_id.clone();
    // 桌面契约：`sessionId = agentId`，首轮创建、后续复用同一会话。
    let session_id = request.agent_id.clone();
    let run_request = RunRequest::with_content(
        request.agent_id,
        Some(session_id),
        vec![ContentBlock::text(request.message)],
    )
    .with_tenant(tenant);
    if let Err(error) = run_request.validate() {
        return compat::error_response(error.code(), error.message());
    }

    let (inner, receiver) = sse::channel();
    let sink = AgentRunSink {
        inner,
        runs: Arc::clone(&state.agent_runs),
        agent: Mutex::new(Some(agent_id.to_string())),
    };
    let service = Arc::clone(&state.service);
    tokio::spawn(async move {
        if let Err(error) = service.run(run_request, &sink, None).await {
            sink.emit(RunEvent::Error {
                error,
                trace_id: None,
            });
        }
    });
    compat::sse_profile::desktop_response_with_budget(receiver, state.stream_budget_bytes)
        .into_response()
}

/// 桌面流的事件出口：在 `Started` 时登记 `agentId → runId`，在终态时清理。
struct AgentRunSink {
    inner: sse::ChannelSink,
    runs: Arc<Mutex<HashMap<String, String>>>,
    agent: Mutex<Option<String>>,
}

impl EventSink for AgentRunSink {
    fn emit(&self, event: RunEvent) {
        match &event {
            RunEvent::Started {
                agent_id, run_id, ..
            } => {
                *self
                    .agent
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) =
                    Some(agent_id.as_str().to_owned());
                self.runs
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .insert(agent_id.as_str().to_owned(), run_id.as_str().to_owned());
            }
            RunEvent::Done { .. } | RunEvent::Error { .. } => {
                if let Some(agent) = self
                    .agent
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .take()
                {
                    self.runs
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .remove(&agent);
                }
            }
            RunEvent::Chunk { .. }
            | RunEvent::ToolCall { .. }
            | RunEvent::ApprovalRequired { .. }
            | RunEvent::QuestionAsked { .. }
            | RunEvent::PluginToolCall { .. } => {}
        }
        self.inner.emit(event);
    }
}

async fn cancel(
    State(state): State<AppState>,
    Tenant(tenant): Tenant,
    payload: Result<Json<AgentCancelRequest>, JsonRejection>,
) -> Result<Json<AgentCancelResponse>, HttpError> {
    let trace_id = new_trace_id();
    let Json(request) = payload.map_err(|rejection| {
        HttpError::from(dsh_types::Error::new(
            dsh_types::ErrorCode::InvalidRequest,
            rejection.body_text(),
        ))
        .with_trace(Some(trace_id.clone()))
    })?;
    let status = state
        .service
        .cancel(request.run_id.as_ref(), &request.agent_id, tenant.as_ref())
        .await
        .map_err(|error| HttpError::from(error).with_trace(Some(trace_id)))?;
    Ok(Json(AgentCancelResponse::new(
        &request.agent_id,
        request.run_id,
        status,
    )))
}

/// 会话事件回放：按 `seq` 升序分页。
async fn session_events(
    State(state): State<AppState>,
    Tenant(tenant): Tenant,
    session_id: Result<Path<dsh_types::SessionId>, PathRejection>,
    query: Result<Query<SessionEventsQuery>, QueryRejection>,
) -> Result<Json<SessionEventsResponse>, HttpError> {
    let trace_id = new_trace_id();
    let Path(session_id) =
        session_id.map_err(|rejection| invalid_request(rejection.body_text(), &trace_id))?;
    let Query(query) =
        query.map_err(|rejection| invalid_request(rejection.body_text(), &trace_id))?;

    let after_seq = match query.after_seq {
        None => 0,
        Some(value) if value >= 0 => value as u64,
        Some(value) => {
            return Err(invalid_request(
                format!("afterSeq must be zero or positive, got {value}"),
                &trace_id,
            ));
        }
    };
    let limit = match query.limit {
        None => EVENTS_DEFAULT_LIMIT as usize,
        Some(value) if (1..=EVENTS_MAX_LIMIT).contains(&value) => value as usize,
        Some(value) => {
            return Err(invalid_request(
                format!("limit must be between 1 and {EVENTS_MAX_LIMIT}, got {value}"),
                &trace_id,
            ));
        }
    };

    let events = state
        .service
        .session_events(&session_id, after_seq, limit, tenant.as_ref())
        .await
        .map_err(|error| HttpError::from(error).with_trace(Some(trace_id)))?;
    let last_seq = events.last().map(|event| event.seq).unwrap_or(0);

    Ok(Json(SessionEventsResponse {
        session_id,
        events,
        last_seq,
    }))
}

/// 安装并激活插件；`sourcePath` 越界返回 `invalid_request`，宿主故障返回 `unavailable`。
async fn plugin_install(
    State(state): State<AppState>,
    Tenant(tenant): Tenant,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    payload: Result<Json<PluginInstallRequest>, JsonRejection>,
) -> Result<Json<PluginStatus>, HttpError> {
    let trace_id = new_trace_id();
    authorize_admin(&state, &headers, connect, &trace_id)?;
    let Some(plugins) = state.plugins.clone() else {
        return Err(unavailable("plugin host is not enabled", &trace_id));
    };
    let Json(request) =
        payload.map_err(|rejection| invalid_request(rejection.body_text(), &trace_id))?;
    let Some(runtime_type) = RuntimeType::parse(&request.runtime_type) else {
        return Err(invalid_request(
            format!("unknown runtimeType: {}", request.runtime_type),
            &trace_id,
        ));
    };
    let install = InstallRequest {
        plugin_id: request.plugin_id.clone(),
        display_name: request.display_name,
        plugin_version: request.plugin_version,
        runtime_type,
        source_path: std::path::PathBuf::from(&request.source_path),
        entrypoint: request.entrypoint,
    };
    plugins
        .install(install)
        .await
        .map_err(|error| HttpError::from(error).with_trace(Some(trace_id.clone())))?;
    record_plugin_lifecycle(
        &state,
        "installed",
        request.plugin_id.as_str(),
        tenant.as_ref(),
    )
    .await;
    let status = plugins
        .activate(&request.plugin_id)
        .await
        .map_err(|error| HttpError::from(error).with_trace(Some(trace_id)))?;
    record_plugin_lifecycle(
        &state,
        "activated",
        request.plugin_id.as_str(),
        tenant.as_ref(),
    )
    .await;
    Ok(Json(status))
}

/// 记录插件生命周期事件；失败只告警。
async fn record_plugin_lifecycle(
    state: &AppState,
    action: &str,
    plugin_id: &str,
    tenant: Option<&dsh_types::TenantId>,
) {
    if let Err(error) = state
        .service
        .record_plugin_event(action, plugin_id, tenant)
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

/// 停用插件（幂等）；未知插件返回 `not_found`。
async fn plugin_deactivate(
    State(state): State<AppState>,
    Tenant(tenant): Tenant,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    plugin_id: Result<Path<PluginId>, PathRejection>,
) -> Result<Json<PluginStatus>, HttpError> {
    let trace_id = new_trace_id();
    authorize_admin(&state, &headers, connect, &trace_id)?;
    let Some(plugins) = state.plugins.clone() else {
        return Err(unavailable("plugin host is not enabled", &trace_id));
    };
    let Path(plugin_id) =
        plugin_id.map_err(|rejection| invalid_request(rejection.body_text(), &trace_id))?;
    let status = plugins
        .deactivate(&plugin_id)
        .await
        .map_err(|error| HttpError::from(error).with_trace(Some(trace_id)))?;
    record_plugin_lifecycle(&state, "deactivated", plugin_id.as_str(), tenant.as_ref()).await;
    Ok(Json(status))
}

/// 管理端点鉴权：配置 token 时校验 `x-plugin-admin-token`；否则仅允许回环地址。
fn authorize_admin(
    state: &AppState,
    headers: &HeaderMap,
    connect: ConnectInfo<SocketAddr>,
    trace_id: &str,
) -> Result<(), HttpError> {
    match &state.plugin_admin_token {
        Some(expected) => {
            let provided = headers
                .get("x-plugin-admin-token")
                .and_then(|value| value.to_str().ok());
            match provided {
                Some(token) if token == expected => Ok(()),
                Some(_) => Err(invalid_request("invalid plugin admin token", trace_id)),
                None => Err(invalid_request("missing x-plugin-admin-token", trace_id)),
            }
        }
        None => {
            if connect.0.ip().is_loopback() {
                Ok(())
            } else {
                Err(invalid_request(
                    "plugin admin endpoints require loopback access when no token is configured",
                    trace_id,
                ))
            }
        }
    }
}

/// 构造 `unavailable` 错误，统一携带 traceId。
fn unavailable(message: impl Into<String>, trace_id: &str) -> HttpError {
    HttpError::from(dsh_types::Error::new(
        dsh_types::ErrorCode::Unavailable,
        message.into(),
    ))
    .with_trace(Some(trace_id.to_owned()))
}

/// 构造 `invalid_request` 错误，统一携带 traceId。
fn invalid_request(message: impl Into<String>, trace_id: &str) -> HttpError {
    HttpError::from(dsh_types::Error::new(
        dsh_types::ErrorCode::InvalidRequest,
        message.into(),
    ))
    .with_trace(Some(trace_id.to_owned()))
}

/// 启动服务并在 `shutdown` 完成时优雅关闭。
pub async fn serve(
    addr: &str,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), std::io::Error> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    serve_with_listener(listener, state, shutdown).await
}

/// 用**已绑定**的 listener 启动服务。
///
/// sidecar 场景下，调用方在 `TcpListener::bind` 成功后先向 stdout 输出就绪信号，
/// 再把 listener 交进来开始 accept，保证「就绪信号发出时端口必然已可连接」。
pub async fn serve_with_listener(
    listener: tokio::net::TcpListener,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), std::io::Error> {
    // 提供对端地址，供插件管理端点在「未配置 token」时做回环判定。
    axum::serve(
        listener,
        build_router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}
