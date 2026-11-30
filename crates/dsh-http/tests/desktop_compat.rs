//! 桌面兼容面 P3/P4 集成测试：会话列表、历史消息、桌面 SSE profile 与按 agentId 取消。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use dsh_case::{AgentService, ModelRuntime, RunRegistry, RunnerConfig, ToolRegistry};
use dsh_domain::{
    BoxFuture, DiscoveryRequest, ModelDiscovery, ModelPort, ModelRequest, ModelStep, ModelStore,
    ModelsSnapshot, Tool,
};
use dsh_http::{AppState, AuthConfig, build_router};
use dsh_infra::{
    EchoTool, FakeModel, FakeScript, InMemorySessionEventLog, InMemorySessionRepository,
    RuntimeModelFactory,
};
use dsh_types::{
    Error, ErrorCode, QuestionDecision, QuestionItem, QuestionStatus, QuestionTicket, RunId,
    TenantId, now_rfc3339,
};
use serde_json::Value;
use tower::ServiceExt;

#[derive(Default)]
struct MemStore {
    state: Mutex<Option<ModelsSnapshot>>,
}

impl ModelStore for MemStore {
    fn load(&self) -> Result<Option<ModelsSnapshot>, Error> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone())
    }

    fn save(&self, snapshot: &ModelsSnapshot) -> Result<(), Error> {
        *self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(snapshot.clone());
        Ok(())
    }
}

struct StubDiscovery;

impl ModelDiscovery for StubDiscovery {
    fn discover<'a>(
        &'a self,
        request: DiscoveryRequest,
    ) -> BoxFuture<'a, Result<Vec<String>, Error>> {
        Box::pin(async move {
            if request.base_url.trim().is_empty() {
                return Err(Error::new(ErrorCode::InvalidRequest, "Base URL 不能为空"));
            }
            Ok(vec!["a".to_owned(), "b".to_owned()])
        })
    }
}

fn app_with_model_and_models(
    model: Arc<dyn ModelPort>,
    models: Option<Arc<ModelRuntime>>,
) -> (Router, AppState) {
    let registry = ToolRegistry::default();
    registry.register(Arc::new(EchoTool) as Arc<dyn Tool>);
    let service = Arc::new(AgentService::new(
        model,
        Arc::new(registry),
        Arc::new(InMemorySessionRepository::default()),
        Arc::new(InMemorySessionEventLog::default()),
        Arc::new(RunRegistry::default()),
        RunnerConfig::default(),
    ));
    let mut state = AppState::new(service);
    if let Some(models) = models {
        state = state.with_models(models, Arc::new(StubDiscovery));
    }
    (build_router(state.clone()), state)
}

fn app_with_model(model: Arc<dyn ModelPort>) -> (Router, AppState) {
    app_with_model_and_models(model, None)
}

fn app() -> Router {
    app_with_model(Arc::new(FakeModel::new(FakeScript::Echo))).0
}

async fn send(
    app: Router,
    method: &str,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let request = builder
        .body(Body::from(body.unwrap_or_default().to_owned()))
        .expect("request");
    let response = app.oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, json)
}

fn agent_message_body() -> &'static str {
    r#"{"agentId":"agent-1","content":[{"type":"text","text":"hi"}]}"#
}

/// 解析 SSE 响应体为 `(event, data)` 列表。
fn parse_sse(bytes: &[u8]) -> Vec<(String, Value)> {
    let text = String::from_utf8(bytes.to_vec()).expect("utf8");
    text.split("\n\n")
        .filter(|block| !block.trim().is_empty())
        .map(|block| {
            let mut name = String::new();
            let mut data = String::new();
            for line in block.lines() {
                if let Some(value) = line.strip_prefix("event: ") {
                    name = value.to_owned();
                } else if let Some(value) = line.strip_prefix("data: ") {
                    data = value.to_owned();
                }
            }
            (name, serde_json::from_str(&data).unwrap_or(Value::Null))
        })
        .collect()
}

#[tokio::test]
async fn empty_database_lists_no_sessions() {
    let (status, _headers, json) = send(app(), "GET", "/api/harness/console/sessions", None).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["code"], "00000");
    assert_eq!(json["data"], serde_json::json!([]));
}

#[tokio::test]
async fn sessions_and_messages_project_native_state() {
    let app = app();
    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/agent/message",
        Some(agent_message_body()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let session_id = json["sessionId"].as_str().expect("session id").to_owned();

    let (status, _headers, list) =
        send(app.clone(), "GET", "/api/harness/console/sessions", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let sessions = list["data"].as_array().expect("array");
    assert_eq!(sessions.len(), 1, "{list}");
    assert_eq!(sessions[0]["agentId"], session_id.as_str());
    assert_eq!(sessions[0]["sessionId"], session_id.as_str());
    assert_eq!(sessions[0]["title"], "hi");
    assert_eq!(sessions[0]["lastMessage"], "echo: hi");
    assert!(sessions[0]["createdAt"].is_string());

    let (status, _headers, history) = send(
        app,
        "GET",
        &format!("/api/harness/console/sessions/{session_id}/messages"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{history}");
    let messages = history["data"].as_array().expect("array");
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["content"], "hi");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["content"], "echo: hi");
}

#[tokio::test]
async fn unknown_session_messages_return_a0404() {
    let (status, _headers, json) = send(
        app(),
        "GET",
        "/api/harness/console/sessions/sess-missing/messages",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], "A0404");
    assert!(json["data"].is_null());
}

#[tokio::test]
async fn desktop_stream_emits_meta_chunk_done_with_session_id() {
    let request = Request::builder()
        .method("POST")
        .uri("/api/agent/stream")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"agentId":"agent-1","message":"hi"}"#))
        .expect("request");
    let response = app().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let events = parse_sse(&bytes);
    let names: Vec<&str> = events.iter().map(|event| event.0.as_str()).collect();
    assert_eq!(names, vec!["meta", "chunk", "done"], "{events:?}");

    let meta = &events[0].1;
    assert_eq!(meta["agentId"], "agent-1");
    assert!(meta["sessionId"].is_string());
    assert!(meta["runId"].is_string());
    let chunk = &events[1].1;
    assert_eq!(chunk["content"], "echo: hi");
    let done = &events[2].1;
    assert_eq!(done["sessionId"], meta["sessionId"]);
    assert_eq!(done["runId"], meta["runId"]);
    assert_eq!(done["finishReason"], "stop");
}

#[tokio::test]
async fn desktop_stream_reuses_session_by_agent_id() {
    let app = app();
    let mut session_ids = Vec::new();
    for message in ["first", "second"] {
        let body = format!(r#"{{"agentId":"agent-reuse","message":"{message}"}}"#);
        let request = Request::builder()
            .method("POST")
            .uri("/api/agent/stream")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .expect("request");
        let response = app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let events = parse_sse(&bytes);
        let meta = &events
            .iter()
            .find(|event| event.0 == "meta")
            .expect("meta event")
            .1;
        session_ids.push(meta["sessionId"].as_str().expect("session id").to_owned());
    }
    assert_eq!(session_ids[0], session_ids[1], "同 agentId 应复用会话");
    assert_eq!(session_ids[0], "agent-reuse", "sessionId 应等于 agentId");

    let (status, _headers, list) = send(app, "GET", "/api/harness/console/sessions", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(
        list["data"].as_array().expect("array").len(),
        1,
        "同 agentId 两轮应只落一个会话：{list}"
    );
}

/// 慢模型：让 run 停留在运行期，供取消测试使用。
struct SlowModel;

impl ModelPort for SlowModel {
    fn step<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, Result<ModelStep, Error>> {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok(ModelStep::Text {
                delta: "late".to_owned(),
            })
        })
    }

    fn name(&self) -> &'static str {
        "slow"
    }
}

#[tokio::test]
async fn cancel_by_agent_id_stops_run_and_cleans_mapping() {
    let (app, state) = app_with_model(Arc::new(SlowModel));
    let request = Request::builder()
        .method("POST")
        .uri("/api/agent/stream")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"agentId":"agent-1","message":"wait"}"#))
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");

    // 等待 Started 登记 agentId → runId。
    for _ in 0..200 {
        if !state.agent_runs.lock().expect("lock").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        state
            .agent_runs
            .lock()
            .expect("lock")
            .contains_key("agent-1"),
        "Started 后应登记 agentId → runId"
    );

    let (status, _headers, json) =
        send(app.clone(), "POST", "/api/agent/agent-1/cancel", None).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["code"], "00000");
    assert_eq!(json["data"]["agentId"], "agent-1");

    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let events = parse_sse(&bytes);
    let done = events
        .iter()
        .find(|event| event.0 == "done")
        .map(|event| &event.1)
        .expect("done event");
    assert_eq!(done["finishReason"], "cancelled");
    assert!(
        state.agent_runs.lock().expect("lock").is_empty(),
        "终态后应清理 agentId → runId"
    );
}

#[tokio::test]
async fn cancel_unknown_agent_returns_a0404() {
    let (status, _headers, json) = send(app(), "POST", "/api/agent/ghost/cancel", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], "A0404");
}

/// 临时工作区根目录；测试结束由调用方清理。
fn temp_workspace_root(label: &str) -> std::path::PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!("dsh-p5-workspace-{label}-{unique}"));
    std::fs::create_dir_all(&root).expect("create workspace root");
    root
}

fn app_with_workspace(root: std::path::PathBuf) -> Router {
    let registry = ToolRegistry::default();
    registry.register(Arc::new(EchoTool) as Arc<dyn Tool>);
    let service = Arc::new(AgentService::new(
        Arc::new(FakeModel::new(FakeScript::Echo)),
        Arc::new(registry),
        Arc::new(InMemorySessionRepository::default()),
        Arc::new(InMemorySessionEventLog::default()),
        Arc::new(RunRegistry::default()),
        RunnerConfig::default(),
    ));
    build_router(AppState::new(service).with_workspace_root(root))
}

#[tokio::test]
async fn workspace_crud_stays_inside_root() {
    let root = temp_workspace_root("crud");
    let app = app_with_workspace(root.clone());

    let (status, _headers, json) = send(app.clone(), "GET", "/api/agent/workspaces", None).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["code"], "00000");
    assert_eq!(json["data"], serde_json::json!([]));

    let (status, _headers, created) = send(
        app.clone(),
        "POST",
        "/api/agent/workspaces",
        Some(r#"{"name":"demo"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["data"][0]["name"], "demo");
    assert!(root.join("demo").is_dir());

    let (status, _headers, renamed) = send(
        app.clone(),
        "PATCH",
        "/api/agent/workspaces/demo",
        Some(r#"{"name":"renamed"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["data"][0]["name"], "renamed");
    assert!(root.join("renamed").is_dir());

    let (status, _headers, deleted) =
        send(app.clone(), "DELETE", "/api/agent/workspaces/renamed", None).await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["data"], serde_json::json!([]));

    // 路径穿越与多段名称一律 A0400。
    for name in ["..", "a/b", "C:evil"] {
        let body = format!(r#"{{"name":"{name}"}}"#);
        let (status, _headers, json) =
            send(app.clone(), "POST", "/api/agent/workspaces", Some(&body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
        assert_eq!(json["code"], "A0400");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn workspaces_without_root_return_empty() {
    let (status, _headers, json) = send(app(), "GET", "/api/agent/workspaces", None).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"], serde_json::json!([]));
}

#[tokio::test]
async fn model_settings_runtime_round_trip() {
    let models = Arc::new(ModelRuntime::bootstrap(
        Arc::new(RuntimeModelFactory::default()),
        Arc::new(MemStore::default()),
        Vec::new(),
    ));
    let app = app_with_model_and_models(Arc::new(FakeModel::new(FakeScript::Echo)), Some(models)).0;

    let (status, _headers, json) =
        send(app.clone(), "GET", "/api/harness/settings/models", None).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"], serde_json::json!([]));

    let body = r#"{"channelCode":"deepseek","displayName":"DeepSeek","providerCode":"deepseek","modelCode":"deepseek-chat","baseUrl":"https://api.deepseek.com","apiKeyRef":"sk-demo","protocol":"openai","enabled":true}"#;
    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/settings/models",
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["channelCode"], "deepseek");
    assert_eq!(json["data"]["active"], true);
    assert_eq!(json["data"]["apiKeyRef"], "sk-demo");

    let (status, _headers, json) =
        send(app.clone(), "GET", "/api/harness/settings/models", None).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(json["data"][0]["modelCode"], "deepseek-chat");

    // 运行时模型只回显四项展示字段，不含 key/baseUrl。
    let (status, _headers, json) =
        send(app.clone(), "GET", "/api/harness/runtime/models", None).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"][0]["modelCode"], "deepseek-chat");
    assert!(json["data"][0]["baseUrl"].is_null());
    assert!(json["data"][0]["apiKeyRef"].is_null());

    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/settings/models/active",
        Some(r#"{"channelCode":"deepseek"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["active"], true);

    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/settings/models/active",
        Some(r#"{"channelCode":"nope"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "A0400");

    let (status, _headers, json) = send(
        app.clone(),
        "DELETE",
        "/api/harness/settings/models/deepseek",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json["data"].is_null());

    let (status, _headers, json) =
        send(app.clone(), "GET", "/api/harness/settings/models", None).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"], serde_json::json!([]));
}

#[tokio::test]
async fn model_discover_proxies_upstream_and_rejects_blank_base_url() {
    let models = Arc::new(ModelRuntime::bootstrap(
        Arc::new(RuntimeModelFactory::default()),
        Arc::new(MemStore::default()),
        Vec::new(),
    ));
    let app = app_with_model_and_models(Arc::new(FakeModel::new(FakeScript::Echo)), Some(models)).0;

    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/settings/models/discover",
        Some(r#"{"baseUrl":"https://api.example.com","protocol":"openai"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"], serde_json::json!(["a", "b"]));

    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/settings/models/discover",
        Some(r#"{"baseUrl":"  "}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "A0400");
}

#[tokio::test]
async fn model_endpoints_require_runtime() {
    let (status, _headers, json) = send(app(), "GET", "/api/harness/settings/models", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{json}");
    assert_eq!(json["code"], "A0503");
}

#[tokio::test]
async fn approvals_and_questions_pending_return_empty_envelopes() {
    let app = app();
    for uri in [
        "/api/harness/approvals/runtime/pending",
        "/api/harness/questions/runtime/pending",
        "/api/harness/channels/presets",
    ] {
        let (status, headers, json) = send(app.clone(), "GET", uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {json}");
        assert_eq!(json["code"], "00000", "{uri}");
        assert_eq!(json["data"], serde_json::json!([]), "{uri}");
        assert!(
            headers.get("x-dsh-degraded").is_none(),
            "{uri} 是显式空态，不应带降级头"
        );
    }
}

#[tokio::test]
async fn question_pending_answer_and_skip_round_trip() {
    let (app, state) = app_with_model(Arc::new(FakeModel::new(FakeScript::Echo)));
    let run_id = RunId::parse("run-1").expect("run");
    let mut receiver = state.service.runs().suspend_question(
        &run_id,
        QuestionTicket {
            id: "qst-1".to_owned(),
            run_id: run_id.clone(),
            session_id: None,
            tenant_id: TenantId::parse("default").expect("tenant"),
            questions: vec![QuestionItem {
                id: "q1".to_owned(),
                question: "继续执行？".to_owned(),
                header: None,
                options: None,
                multi_select: false,
            }],
            created_at: now_rfc3339(),
            status: QuestionStatus::Pending,
            resolved_at: None,
        },
    );

    let (status, _headers, json) = send(
        app.clone(),
        "GET",
        "/api/harness/questions/runtime/pending",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"][0]["questionId"], "qst-1");
    assert_eq!(json["data"][0]["questions"][0]["id"], "q1");

    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/questions/runtime/qst-1/answer",
        Some(r#"{"answers":[{"id":"q1","selected":["是"]}]}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["submitted"], true);
    assert!(matches!(
        receiver.try_recv(),
        Ok(QuestionDecision::Answer(answers)) if answers.len() == 1
    ));

    // 重复回答 → A0409。
    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/questions/runtime/qst-1/answer",
        Some(r#"{"answers":[]}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], "A0409");

    // 未知问题单 → A0404。
    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/questions/qst-unknown/skip",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], "A0404");

    // 设计路径跳过。
    let run_id = RunId::parse("run-2").expect("run");
    let mut receiver = state.service.runs().suspend_question(
        &run_id,
        QuestionTicket {
            id: "qst-2".to_owned(),
            run_id: run_id.clone(),
            session_id: None,
            tenant_id: TenantId::parse("default").expect("tenant"),
            questions: vec![QuestionItem {
                id: "q1".to_owned(),
                question: "继续执行？".to_owned(),
                header: None,
                options: None,
                multi_select: false,
            }],
            created_at: now_rfc3339(),
            status: QuestionStatus::Pending,
            resolved_at: None,
        },
    );
    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/questions/qst-2/skip",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["submitted"], true);
    assert!(matches!(
        receiver.try_recv(),
        Ok(QuestionDecision::Skip { .. })
    ));
    assert!(state.service.runs().pending_questions(None).is_empty());
}

#[tokio::test]
async fn t2_fallback_paths_return_empty_and_marker() {
    let app = app();
    for uri in [
        "/api/harness/bots",
        "/api/harness/digital-humans",
        "/api/harness/devices",
        "/api/harness/connectors",
        "/api/harness/collaboration",
    ] {
        let (status, headers, json) = send(app.clone(), "GET", uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {json}");
        assert_eq!(json["code"], "00000", "{uri}");
        assert_eq!(json["data"], serde_json::json!([]), "{uri}");
        assert_eq!(
            headers
                .get("x-dsh-degraded")
                .and_then(|value| value.to_str().ok()),
            Some("1"),
            "{uri} 兜底响应应带降级头"
        );
    }
}

#[tokio::test]
async fn plugin_actions_degrade_without_host_and_reject_unsupported() {
    let app = app();
    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/plugins/activate",
        Some(r#"{"pluginId":"sample-plugin"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{json}");
    assert_eq!(json["code"], "A0503");

    for uri in [
        "/api/harness/plugins/sample-plugin/uninstall",
        "/api/harness/plugins/analyze-jar",
        "/api/harness/plugins/analyze-maven",
    ] {
        let (status, _headers, json) = send(app.clone(), "POST", uri, Some("{}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {json}");
        assert_eq!(json["code"], "A0400", "{uri}");
    }
}

#[tokio::test]
async fn auth_does_not_break_desktop_routes() {
    // 鉴权启用时桌面路由同样受保护；带 key 正常，缺 key 401。
    let registry = ToolRegistry::default();
    registry.register(Arc::new(EchoTool) as Arc<dyn Tool>);
    let service = Arc::new(AgentService::new(
        Arc::new(FakeModel::new(FakeScript::Echo)),
        Arc::new(registry),
        Arc::new(InMemorySessionRepository::default()),
        Arc::new(InMemorySessionEventLog::default()),
        Arc::new(RunRegistry::default()),
        RunnerConfig::default(),
    ));
    let app = build_router(
        AppState::new(service).with_auth(AuthConfig::from_config(Some("secret"), None)),
    );
    let (status, _headers, json) =
        send(app.clone(), "GET", "/api/harness/console/sessions", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{json}");
    assert_eq!(json["code"], "A0401");

    let request = Request::builder()
        .method("GET")
        .uri("/api/harness/console/sessions")
        .header("x-api-key", "secret")
        .body(Body::empty())
        .expect("request");
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
}
