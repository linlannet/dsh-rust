//! 连接器兼容面集成测试：状态机、OAuth 回调、鉴权豁免与未装配降级。

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use dsh_case::{AgentService, ConnectorAccounts, RunRegistry, RunnerConfig, ToolRegistry};
use dsh_domain::{
    BoxFuture, ConnectorAccountError, ConnectorAccountPort, ConnectorAccountRegistry,
    ConnectorAccountService, ConnectorConnection, ConnectorTokenGrant, Tool,
};
use dsh_http::{AppState, AuthConfig, build_router};
use dsh_infra::{
    AesGcmTokenCache, EchoTool, FakeModel, FakeScript, InMemorySessionEventLog,
    InMemorySessionRepository,
};
use serde_json::Value;
use tower::ServiceExt;

/// 假 Provider 行为：服务端取号（connect 直接成功）或 OAuth2 授权码。
#[derive(Clone, Copy)]
enum FakeMode {
    ServerSide,
    OAuth,
}

struct FakeConnector {
    id: &'static str,
    mode: FakeMode,
}

impl ConnectorAccountPort for FakeConnector {
    fn connector_id(&self) -> &str {
        self.id
    }

    fn connect(&self) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        let id = self.id;
        Box::pin(async move {
            match self.mode {
                FakeMode::ServerSide => Ok(ConnectorConnection::Authorized(
                    ConnectorTokenGrant::new("server-token", None, 3_600),
                )),
                FakeMode::OAuth => Ok(ConnectorConnection::AuthorizationRequired {
                    authorization_url: format!("https://example.test/{id}/authorize"),
                    authorization_state: format!("state-{id}"),
                }),
            }
        })
    }

    fn complete_authorization(
        &self,
        code: &str,
        _state: &str,
    ) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        let code = code.to_owned();
        Box::pin(async move {
            Ok(ConnectorConnection::Authorized(ConnectorTokenGrant::new(
                format!("token-{code}"),
                Some("refresh-token".to_owned()),
                3_600,
            )))
        })
    }

    fn refresh(
        &self,
        _current: &ConnectorTokenGrant,
    ) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        Box::pin(async {
            Ok(ConnectorConnection::Authorized(ConnectorTokenGrant::new(
                "refreshed-token",
                None,
                3_600,
            )))
        })
    }
}

fn connectors() -> Arc<ConnectorAccounts> {
    let registry = ConnectorAccountRegistry::new();
    registry
        .register(Arc::new(FakeConnector {
            id: "oauthconn",
            mode: FakeMode::OAuth,
        }))
        .expect("register oauth connector");
    registry
        .register(Arc::new(FakeConnector {
            id: "serverconn",
            mode: FakeMode::ServerSide,
        }))
        .expect("register server connector");
    let service =
        ConnectorAccountService::new(Arc::new(registry), Arc::new(AesGcmTokenCache::generated()));
    Arc::new(ConnectorAccounts::new(Arc::new(service)))
}

fn router(auth: AuthConfig) -> Router {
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
    let state = AppState::new(service)
        .with_auth(auth)
        .with_connectors(connectors());
    build_router(state)
}

async fn send(
    app: Router,
    method: &str,
    uri: &str,
    key: Option<&str>,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(key) = key {
        builder = builder.header("x-api-key", key);
    }
    let request = builder.body(Body::empty()).expect("request");
    let response = app.oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, json)
}

#[tokio::test]
async fn connectors_return_a0503_when_not_configured() {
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
    let app = build_router(AppState::new(service));
    let (status, _headers, json) = send(app, "GET", "/api/harness/connectors/accounts", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{json}");
    assert_eq!(json["code"], "A0503");
}

#[tokio::test]
async fn assessments_expose_full_catalog() {
    let app = router(AuthConfig::default());
    let (status, _headers, json) =
        send(app, "GET", "/api/harness/connectors/assessments", None).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["code"], "00000");
    let items = json["data"].as_array().expect("assessments array");
    assert_eq!(items.len(), 7, "评估目录应保持 7 条");
    assert_eq!(
        items[0]["connectorId"], "feishu",
        "顺序与 Java 评估目录一致"
    );
    assert_eq!(items[0]["localizedNames"]["zh-CN"], "飞书");
}

#[tokio::test]
async fn server_side_connector_connects_and_disconnects() {
    let app = router(AuthConfig::default());
    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/connectors/accounts/serverconn/connect",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["state"], "CONNECTED");
    assert_eq!(json["data"]["connected"], true);
    assert!(json["data"].get("expiresAt").is_some());

    let (_, _headers, json) =
        send(app.clone(), "GET", "/api/harness/connectors/accounts", None).await;
    let accounts = json["data"].as_array().expect("accounts array");
    let ids: Vec<&str> = accounts
        .iter()
        .map(|item| item["connectorId"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(ids, vec!["oauthconn", "serverconn"], "按 connectorId 升序");

    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/connectors/accounts/serverconn/refresh",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["state"], "CONNECTED");

    let (status, _headers, json) = send(
        app,
        "POST",
        "/api/harness/connectors/accounts/serverconn/disconnect",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["state"], "DISCONNECTED");
    assert_eq!(json["data"]["connected"], false);
}

#[tokio::test]
async fn oauth_connector_requires_state_before_token_exchange() {
    let app = router(AuthConfig::default());

    // 未发起连接直接回调：一次性 state 不存在，返回可诊断错误态而不是令牌。
    let (status, _headers, json) = send(
        app.clone(),
        "GET",
        "/api/harness/connectors/accounts/oauthconn/oauth/callback?code=c1&state=state-oauthconn",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["state"], "ERROR");
    assert_eq!(
        json["data"]["diagnostic"]["code"],
        "AUTHORIZATION_NOT_STARTED"
    );

    let (status, _headers, json) = send(
        app.clone(),
        "POST",
        "/api/harness/connectors/accounts/oauthconn/connect",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["state"], "AUTHORIZATION_REQUIRED");
    assert_eq!(
        json["data"]["authorizationUrl"],
        "https://example.test/oauthconn/authorize"
    );

    // state 不匹配同样被拒绝，且不写入令牌。
    let (status, _headers, json) = send(
        app.clone(),
        "GET",
        "/api/harness/connectors/accounts/oauthconn/oauth/callback?code=c1&state=wrong",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["state"], "ERROR");
    assert_eq!(
        json["data"]["diagnostic"]["code"],
        "AUTHORIZATION_STATE_MISMATCH"
    );

    // 重新发起后回调成功换令牌，状态转为 CONNECTED。
    let (_, _headers, _json) = send(
        app.clone(),
        "POST",
        "/api/harness/connectors/accounts/oauthconn/connect",
        None,
    )
    .await;
    let (status, _headers, json) = send(
        app,
        "GET",
        "/api/harness/connectors/accounts/oauthconn/oauth/callback?code=c1&state=state-oauthconn",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["state"], "CONNECTED");
}

#[tokio::test]
async fn unknown_connector_is_invalid_request() {
    let app = router(AuthConfig::default());
    let (status, _headers, json) =
        send(app, "GET", "/api/harness/connectors/accounts/unknown", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "A0400");
}

#[tokio::test]
async fn oauth_callback_is_exempt_from_api_key() {
    let auth = AuthConfig::from_config(Some("secret-key"), None);
    let app = router(auth);
    let (_, _headers, _json) = send(
        app.clone(),
        "POST",
        "/api/harness/connectors/accounts/oauthconn/connect",
        Some("secret-key"),
    )
    .await;
    // 回调由浏览器直接打开：不带凭证也应通过 state 校验。
    let (status, _headers, json) = send(
        app.clone(),
        "GET",
        "/api/harness/connectors/accounts/oauthconn/oauth/callback?code=c1&state=state-oauthconn",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["data"]["state"], "CONNECTED");

    // 其余连接器端点仍受 API Key 保护。
    let (status, _headers, json) = send(app, "GET", "/api/harness/connectors/accounts", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{json}");
    assert_eq!(json["code"], "A0401");
}
