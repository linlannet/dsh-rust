//! P7 审批集成测试：命中策略 → SSE `approval` → 待审批列表 → 决策 → 流收尾。

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use dsh_case::{AgentService, RunRegistry, RunnerConfig, ToolPolicyRuntime, ToolRegistry};
use dsh_domain::Tool;
use dsh_http::{AppState, build_router};
use dsh_infra::{
    ClockTool, FakeModel, FakeScript, InMemorySessionEventLog, InMemorySessionRepository,
};
use dsh_types::{JsonValue, PolicyAction, PolicyRule, TimeoutAction, ToolPolicy};
use serde_json::Value;
use tower::ServiceExt;

fn app() -> (Router, AppState) {
    let registry = ToolRegistry::default();
    registry.register(Arc::new(ClockTool) as Arc<dyn Tool>);
    let sessions = Arc::new(InMemorySessionRepository::default());
    let runs = Arc::new(RunRegistry::default());
    let policy = Arc::new(ToolPolicyRuntime::new(
        ToolPolicy {
            rules: vec![PolicyRule {
                tool: "clock".to_owned(),
                action: PolicyAction::Approve,
                arguments: Vec::new(),
                reason: Some("clock requires approval".to_owned()),
            }],
            default: PolicyAction::Allow,
        },
        Duration::from_secs(2),
        TimeoutAction::Deny,
    ));
    let service = Arc::new(
        AgentService::new(
            Arc::new(FakeModel::new(FakeScript::Tool)),
            Arc::new(registry),
            sessions,
            Arc::new(InMemorySessionEventLog::default()),
            runs,
            RunnerConfig::default(),
        )
        .with_tool_policy(Arc::clone(&policy)),
    );
    let state = AppState::new(service).with_tool_policy(policy);
    (build_router(state.clone()), state)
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

async fn wait_pending(app: &Router) -> String {
    for _ in 0..400 {
        let (status, _headers, json) = send(
            app.clone(),
            "GET",
            "/api/harness/approvals/runtime/pending",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{json}");
        if let Some(ticket) = json["data"].as_array().and_then(|items| items.first()) {
            if let Some(id) = ticket["approvalId"].as_str() {
                return id.to_owned();
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("no pending approval appeared");
}

#[tokio::test]
async fn approval_suspends_stream_and_resumes_after_approval() {
    let (app, _state) = app();
    let stream_app = app.clone();
    let stream = tokio::spawn(async move {
        let request = Request::builder()
            .method("POST")
            .uri("/api/agent/stream")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"agentId":"agent-1","message":"time"}"#))
            .expect("request");
        let response = stream_app.oneshot(request).await.expect("stream response");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        parse_sse(&bytes)
    });

    let approval_id = wait_pending(&app).await;
    let (status, _headers, pending) = send(
        app.clone(),
        "GET",
        "/api/harness/approvals/runtime/pending",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ticket = &pending["data"][0];
    assert_eq!(ticket["approvalId"], approval_id.as_str());
    assert_eq!(ticket["toolName"], "clock");
    assert!(ticket["arguments"].is_object());

    let uri = format!("/api/harness/approvals/runtime/{approval_id}/resolve");
    let (status, _headers, resolved) = send(
        app.clone(),
        "POST",
        &uri,
        Some(r#"{"verdict":"ALLOW_ONCE"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert_eq!(resolved["code"], "00000");
    assert_eq!(resolved["data"]["status"], "approved");

    let events = stream.await.expect("join");
    let names: Vec<&str> = events.iter().map(|event| event.0.as_str()).collect();
    assert!(names.contains(&"approval"), "{names:?}");
    assert_eq!(names.last().copied(), Some("done"), "{names:?}");
    let approval = events
        .iter()
        .find(|event| event.0 == "approval")
        .map(|event| &event.1)
        .expect("approval event");
    assert_eq!(approval["approvalId"], approval_id.as_str());
    assert!(approval["runId"].is_string());
    assert_eq!(approval["policy"], "clock requires approval");

    let (status, _headers, conflict) = send(app, "POST", &uri, Some(r#"{"verdict":"DENY"}"#)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["code"], "A0409");
}

#[tokio::test]
async fn resolve_unknown_approval_returns_not_found() {
    let (app, _state) = app();
    let (status, _headers, json) = send(
        app,
        "POST",
        "/api/harness/approvals/runtime/apv-unknown/resolve",
        Some(r#"{"verdict":"ALLOW_ONCE"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], "A0404");
}

#[tokio::test]
async fn unknown_verdict_is_rejected() {
    let (app, state) = app();
    let run_id = dsh_case::new_run_id();
    let ticket = dsh_types::ApprovalTicket {
        id: "apv-test".to_owned(),
        run_id,
        session_id: None,
        tenant_id: dsh_types::TenantId::parse("default").expect("tenant"),
        tool_name: "clock".to_owned(),
        arguments: JsonValue::Null,
        policy: "approve".to_owned(),
        created_at: dsh_types::now_rfc3339(),
        status: dsh_types::ApprovalStatus::Pending,
        resolved_at: None,
    };
    let _receiver = state
        .service
        .runs()
        .suspend(&dsh_types::RunId::parse("run-test").expect("run"), ticket);

    let (status, _headers, json) = send(
        app,
        "POST",
        "/api/harness/approvals/runtime/apv-test/resolve",
        Some(r#"{"verdict":"WHATEVER"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "A0400");
}
