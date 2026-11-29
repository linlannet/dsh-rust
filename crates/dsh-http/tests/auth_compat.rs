//! 鉴权（P9）、多租户隔离（P10）与桌面兼容面（P2）的端到端测试。
//!
//! 通过 `tower::ServiceExt::oneshot` 直接驱动路由，不启动真实 TCP 服务。
//! 关键区分：401 由中间件直接返回兼容信封 `A0401`（所有端点）；
//! 原生端点（`/api/sessions/*`、`/api/agent/*`）的业务错误走原生 `{code}` 契约，
//! 仅 `/api/harness/**` 兼容面使用 A 编码信封。

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode};
use dsh_case::{AgentService, RunRegistry, RunnerConfig, ToolRegistry};
use dsh_domain::Tool;
use dsh_http::{AppState, AuthConfig, build_router};
use dsh_infra::{
    EchoTool, FakeModel, FakeScript, InMemorySessionEventLog, InMemorySessionRepository,
};
use serde_json::Value;
use tower::ServiceExt;

/// 构造启用了指定鉴权配置的测试路由（共享同一会话存储，便于多租户隔离断言）。
fn app_with_auth(auth: AuthConfig) -> Router {
    app_with_auth_and_strict(auth, false)
}

/// 构造启用鉴权并可选开启兼容面严格模式的测试路由。
fn app_with_auth_and_strict(auth: AuthConfig, compat_strict: bool) -> Router {
    let registry = ToolRegistry::default();
    registry.register(Arc::new(EchoTool) as Arc<dyn Tool>);
    let service = AgentService::new(
        Arc::new(FakeModel::new(FakeScript::Echo)),
        Arc::new(registry),
        Arc::new(InMemorySessionRepository::default()),
        Arc::new(InMemorySessionEventLog::default()),
        Arc::new(RunRegistry::default()),
        RunnerConfig::default(),
    );
    let mut state = AppState::new(Arc::new(service)).with_auth(auth);
    if compat_strict {
        state = state.with_compat_strict(true);
    }
    build_router(state)
}

/// 发起请求并返回（状态码，响应头，JSON body）。非 GET/OPTIONS 自动带 content-type。
async fn request(
    app: Router,
    method: &str,
    uri: &str,
    headers: HeaderMap,
    body: &str,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers.iter() {
        builder = builder.header(name, value);
    }
    if method != "GET" && method != "OPTIONS" {
        builder = builder.header("content-type", "application/json");
    }
    let request = builder.body(Body::from(body.to_owned())).expect("request");
    let mut request = request;
    // 管理端点（回环判定）依赖 ConnectInfo；测试统一注入回环地址。
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 54321))));
    let response = app.oneshot(request).await.expect("response");
    let status = response.status();
    let resp_headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, resp_headers, json)
}

fn key_header(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", value.parse().expect("header value"));
    headers
}

fn bearer_header(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::AUTHORIZATION,
        format!("Bearer {value}").parse().expect("header value"),
    );
    headers
}

fn tenant_header(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-tenant-id", value.parse().expect("header value"));
    headers
}

const MESSAGE_BODY: &str = r#"{"agentId":"agent-1","content":[{"type":"text","text":"hi"}]}"#;

// ── 鉴权（P9） ──────────────────────────────────────────────────────────

#[tokio::test]
async fn auth_disabled_allows_requests_without_key() {
    // 未配置 key → 鉴权关闭，所有请求放行（向后兼容 0.2.2）。
    let app = app_with_auth(AuthConfig::default());
    let (status, _headers, json) = request(
        app,
        "POST",
        "/api/agent/message",
        HeaderMap::new(),
        MESSAGE_BODY,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["finishReason"], "stop");
}

#[tokio::test]
async fn auth_enabled_native_endpoint_rejects_missing_key_with_a0401() {
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));
    // 原生端点同样受全局鉴权保护；401 走兼容信封。
    let (status, _headers, json) = request(
        app,
        "POST",
        "/api/agent/message",
        HeaderMap::new(),
        MESSAGE_BODY,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{json}");
    assert_eq!(json["code"], "A0401");
    assert!(json["data"].is_null(), "data 应为 null: {json}");
    assert!(json["info"].is_string(), "info 应为用户可读消息: {json}");
}

#[tokio::test]
async fn auth_enabled_accepts_x_api_key() {
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));
    let (status, _headers, json) = request(
        app,
        "POST",
        "/api/agent/message",
        key_header("secret"),
        MESSAGE_BODY,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["finishReason"], "stop");
}

#[tokio::test]
async fn auth_enabled_accepts_bearer_token() {
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));
    let (status, _headers, json) = request(
        app,
        "POST",
        "/api/agent/message",
        bearer_header("secret"),
        MESSAGE_BODY,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["finishReason"], "stop");
}

#[tokio::test]
async fn auth_enabled_rejects_invalid_key() {
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));
    let (status, _headers, json) = request(
        app,
        "GET",
        "/api/harness/console/sessions",
        key_header("wrong"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{json}");
    assert_eq!(json["code"], "A0401");
}

#[tokio::test]
async fn config_effective_is_exempt_from_auth() {
    // 白名单：桌面 readHealth 轮询不携带 key 也能读。
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));
    let (status, _headers, json) = request(
        app,
        "GET",
        "/api/harness/config/effective",
        HeaderMap::new(),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["code"], "00000");
}

#[tokio::test]
async fn api_key_management_lists_adds_and_deletes() {
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));

    // 初始只有环境变量 key，且只返回掩码。
    let (status, _h, json) = request(
        app.clone(),
        "GET",
        "/api/harness/settings/api-keys",
        key_header("secret"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["code"], "00000");
    assert_eq!(json["data"].as_array().expect("array").len(), 1);
    assert!(!json["data"][0]["hint"].as_str().unwrap().contains("secret"));

    // 新增 managed key，并立即用于受保护端点。
    let (status, _h, json) = request(
        app.clone(),
        "POST",
        "/api/harness/settings/api-keys",
        key_header("secret"),
        r#"{"key":"runtime-key-123","tenant":"tenant-x"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["tenant"], "tenant-x");
    let id = json["data"]["id"].as_str().expect("id").to_owned();

    let (status, _h, json) = request(
        app.clone(),
        "GET",
        "/api/harness/console/sessions",
        key_header("runtime-key-123"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["code"], "00000");

    // 删除后该 key 立即失效。
    let (status, _h, json) = request(
        app.clone(),
        "DELETE",
        "/api/harness/settings/api-keys",
        key_header("secret"),
        &format!(r#"{{"id":"{id}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["removed"], true);

    let (status, _h, json) = request(
        app,
        "GET",
        "/api/harness/console/sessions",
        key_header("runtime-key-123"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{json}");
    assert_eq!(json["code"], "A0401");
}

#[tokio::test]
async fn health_is_exempt_from_auth() {
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));
    let (status, _headers, json) = request(app, "GET", "/health", HeaderMap::new(), "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["status"], "ok");
}

// ── 多租户隔离（P10） ────────────────────────────────────────────────────

/// 用 k1 发起一轮对话，返回 `(app, session_id, run_id)`。
async fn tenant_creates_session() -> (Router, String, String) {
    let app = app_with_auth(AuthConfig::from_config(
        None,
        Some("k1:tenant-a,k2:tenant-b"),
    ));
    let (status, _h, json) = request(
        app.clone(),
        "POST",
        "/api/agent/message",
        key_header("k1"),
        MESSAGE_BODY,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let session_id = json["sessionId"].as_str().expect("session id").to_owned();
    let run_id = json["runId"].as_str().expect("run id").to_owned();
    (app, session_id, run_id)
}

#[tokio::test]
async fn same_tenant_can_read_own_session_events() {
    let (app, session_id, _run_id) = tenant_creates_session().await;
    let (status, _h, json) = request(
        app,
        "GET",
        &format!("/api/sessions/{session_id}/events"),
        key_header("k1"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["sessionId"], session_id.as_str());
}

#[tokio::test]
async fn cross_tenant_session_events_return_not_found() {
    let (app, session_id, _run_id) = tenant_creates_session().await;
    // 租户 b 持有合法 key，但会话归属租户 a → 按 not_found 处理，避免泄漏存在性。
    let (status, _h, json) = request(
        app,
        "GET",
        &format!("/api/sessions/{session_id}/events"),
        key_header("k2"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    // 原生端点走原生错误契约：code 为 not_found（非 A0404）。
    assert_eq!(json["code"], "not_found", "{json}");
}

#[tokio::test]
async fn cross_tenant_run_with_others_session_returns_not_found() {
    let (app, session_id, _run_id) = tenant_creates_session().await;
    let body = format!(
        r#"{{"agentId":"agent-1","sessionId":"{session_id}","content":[{{"type":"text","text":"again"}}]}}"#
    );
    let (status, _h, json) =
        request(app, "POST", "/api/agent/message", key_header("k2"), &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], "not_found", "{json}");
}

#[tokio::test]
async fn cross_tenant_cancel_returns_not_found() {
    let (app, _session_id, run_id) = tenant_creates_session().await;
    let body = format!(r#"{{"agentId":"agent-1","runId":"{run_id}"}}"#);
    let (status, _h, json) =
        request(app, "POST", "/api/agent/cancel", key_header("k2"), &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], "not_found", "{json}");
}

#[tokio::test]
async fn tenant_header_isolates_desktop_sessions_without_auth() {
    // 未配置 key 时，`X-Tenant-Id` 决定租户；缺失归 default。
    let app = app_with_auth(AuthConfig::default());
    let (status, _h, json) = request(
        app.clone(),
        "POST",
        "/api/agent/message",
        tenant_header("tenant-a"),
        MESSAGE_BODY,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let session_id = json["sessionId"].as_str().expect("session id").to_owned();

    let (status, _h, json) = request(
        app.clone(),
        "GET",
        "/api/harness/console/sessions",
        tenant_header("tenant-a"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let session_ids: Vec<&str> = json["data"]
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|entry| entry["sessionId"].as_str())
        .collect();
    assert!(session_ids.contains(&session_id.as_str()), "{json}");

    // 其它租户既看不到会话列表，也读不到消息（A0404）。
    let (status, _h, json) = request(
        app.clone(),
        "GET",
        "/api/harness/console/sessions",
        tenant_header("tenant-b"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"], serde_json::json!([]), "{json}");

    let (status, _h, json) = request(
        app,
        "GET",
        &format!("/api/harness/console/sessions/{session_id}/messages"),
        tenant_header("tenant-b"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], "A0404", "{json}");
}

// ── 桌面兼容面（P2） ─────────────────────────────────────────────────────

#[tokio::test]
async fn config_effective_returns_envelope() {
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));
    let (status, _h, json) = request(
        app,
        "GET",
        "/api/harness/config/effective",
        key_header("secret"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["code"], "00000", "{json}");
    assert_eq!(json["info"], "ok");
    let data = &json["data"];
    assert!(data["version"].is_string(), "{data}");
    assert_eq!(data["contractVersion"], "1.0.0-draft.1");
    assert_eq!(data["runtime"], "dsh-rust");
    assert!(data["capabilities"].is_array(), "{data}");
}

#[tokio::test]
async fn unimplemented_compat_get_returns_degraded_empty_with_marker() {
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));
    let (status, headers, json) = request(
        app,
        "GET",
        "/api/harness/sessions",
        key_header("secret"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["code"], "00000", "{json}");
    assert_eq!(json["data"], serde_json::json!([]), "{json}");
    assert_eq!(
        headers.get("x-dsh-degraded").and_then(|v| v.to_str().ok()),
        Some("1"),
        "降级响应须带 x-dsh-degraded:1 头"
    );
}

#[tokio::test]
async fn unimplemented_compat_post_returns_degraded_null() {
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));
    let (status, _h, json) = request(
        app,
        "POST",
        "/api/harness/sessions",
        key_header("secret"),
        "{}",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["code"], "00000", "{json}");
    assert!(json["data"].is_null(), "非 GET 降级 data 应为 null: {json}");
}

#[tokio::test]
async fn strict_mode_returns_404_envelope_for_unimplemented() {
    let app = app_with_auth_and_strict(AuthConfig::from_config(Some("secret"), None), true);
    let (status, _h, json) = request(
        app,
        "GET",
        "/api/harness/sessions",
        key_header("secret"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    // 兼容面 404 走 A 编码信封。
    assert_eq!(json["code"], "A0404", "{json}");
    assert!(json["data"].is_null(), "{json}");
}

#[tokio::test]
async fn cors_preflight_returns_204_and_echoes_origin() {
    let app = app_with_auth(AuthConfig::from_config(Some("secret"), None));
    let mut headers = HeaderMap::new();
    headers.insert(
        "origin",
        "http://localhost:5173".parse().expect("origin header"),
    );
    headers.insert("access-control-request-method", "GET".parse().unwrap());
    let (status, resp_headers, _json) =
        request(app, "OPTIONS", "/api/harness/config/effective", headers, "").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        resp_headers
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("http://localhost:5173"),
        "白名单为空时应回显任意 Origin"
    );
    assert!(resp_headers.contains_key("access-control-allow-headers"));
}
