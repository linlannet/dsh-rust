//! 插件管理端点集成测试：install / list / deactivate + 鉴权 + 错误映射。
//!
//! 需要真实 MockHost 的用例通过当前测试可执行文件定位同 target 目录下的
//! `dsh-plugin-host-mock`（`cargo test --workspace` 会构建该 bin）。

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use dsh_case::{AgentService, RunRegistry, RunnerConfig, ToolRegistry};
use dsh_http::{AppState, build_router};
use dsh_infra::{FakeModel, FakeScript, InMemorySessionEventLog, InMemorySessionRepository};
use dsh_plugin_host::{HostConfig, PluginHostConfig, PluginHostService, PromptSet};
use serde_json::{Value, json};
use tower::ServiceExt;

const LOOPBACK: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 18080));
const NON_LOOPBACK: SocketAddr =
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 10), 18080));

fn mock_binary() -> PathBuf {
    let exe = std::env::current_exe().expect("current exe");
    let debug = exe
        .parent() // .../target/debug/deps
        .and_then(Path::parent) // .../target/debug
        .expect("debug dir");
    let path = debug.join("dsh-plugin-host-mock");
    assert!(
        path.exists(),
        "mock host binary not found at {}; build it with `cargo build -p dsh-plugin-host --bin dsh-plugin-host-mock`",
        path.display()
    );
    path
}

fn agent(registry: Arc<ToolRegistry>) -> Arc<AgentService> {
    Arc::new(AgentService::new(
        Arc::new(FakeModel::new(FakeScript::Echo)),
        registry,
        Arc::new(InMemorySessionRepository::default()),
        Arc::new(InMemorySessionEventLog::default()),
        Arc::new(RunRegistry::default()),
        RunnerConfig::default(),
    ))
}

/// 未启用宿主的 app（`plugins = None`）。
fn app_without_host(token: Option<&str>) -> Router {
    let mut state = AppState::new(agent(Arc::new(ToolRegistry::default())));
    state.plugin_admin_token = token.map(str::to_string);
    build_router(state)
}

/// 启用真实 MockHost 的 app，返回路由、宿主服务、共享注册表与插件根目录。
async fn app_with_host(
    token: Option<&str>,
) -> (Router, Arc<PluginHostService>, Arc<ToolRegistry>, PathBuf) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("dsh-p5-http-{}-{unique}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create plugin root");
    std::fs::write(root.join("sample-plugin-0.1.0.jar"), b"mock").expect("write jar");

    let registry = Arc::new(ToolRegistry::default());
    let host = HostConfig::new(mock_binary().to_string_lossy().into_owned());
    let config = PluginHostConfig {
        plugin_root: root.clone(),
        ..Default::default()
    };
    let service = Arc::new(
        PluginHostService::start(&host, registry.clone(), Arc::new(PromptSet::new()), config)
            .await
            .expect("start host"),
    );
    let state = AppState::new(agent(registry.clone()))
        .with_plugins(service.clone(), token.map(str::to_string));
    (build_router(state), service, registry, root)
}

fn request(
    method: &str,
    uri: &str,
    body: Option<String>,
    addr: SocketAddr,
    token: Option<&str>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    if let Some(token) = token {
        builder = builder.header("x-plugin-admin-token", token);
    }
    let mut request = builder
        .body(Body::from(body.unwrap_or_default()))
        .expect("request");
    request.extensions_mut().insert(ConnectInfo(addr));
    request
}

async fn send(app: Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn install_body(source_path: &Path) -> String {
    json!({
        "pluginId": "sample-plugin",
        "displayName": "示例插件",
        "pluginVersion": "0.1.0",
        "runtimeType": "JAVA_NATIVE",
        "sourcePath": source_path.to_string_lossy(),
        "entrypoint": "com.example.SamplePlugin",
    })
    .to_string()
}

#[tokio::test]
async fn reload_endpoint_reactivates_plugin() {
    let (app, service, registry, root) = app_with_host(None).await;
    let source = root.join("sample-plugin-0.1.0.jar");
    let (status, _) = send(
        app.clone(),
        request(
            "POST",
            "/api/harness/plugins/install",
            Some(install_body(&source)),
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = send(
        app.clone(),
        request(
            "POST",
            "/api/harness/plugins/activate",
            Some(json!({"pluginId": "sample-plugin"}).to_string()),
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tool_name = "plugin__sample-plugin__now";
    assert!(registry.get(tool_name).is_some());

    let (status, body) = send(
        app,
        request(
            "POST",
            "/api/harness/plugins/sample-plugin/reload",
            None,
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["code"], "00000");
    assert_eq!(body["data"]["status"], "ACTIVE");
    assert!(registry.get(tool_name).is_some(), "reload 后工具恢复");

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn install_list_deactivate_flow_registers_and_removes_tool() {
    let (app, service, registry, root) = app_with_host(None).await;
    let tool_name = "plugin__sample-plugin__now";

    let (status, body) = send(
        app.clone(),
        request(
            "POST",
            "/api/harness/plugins/install",
            Some(install_body(&root.join("sample-plugin-0.1.0.jar"))),
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "active");
    assert_eq!(body["tools"], 1);
    assert!(
        registry.get(tool_name).is_some(),
        "安装并激活后插件工具应注册"
    );

    let (status, list) = send(
        app.clone(),
        request("GET", "/api/harness/plugins", None, LOOPBACK, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["code"], "00000");
    assert_eq!(list["data"][0]["pluginId"], "sample-plugin");
    assert_eq!(list["data"][0]["status"], "ACTIVE");

    let (status, body) = send(
        app.clone(),
        request(
            "POST",
            "/api/harness/plugins/sample-plugin/deactivate",
            None,
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "inactive");
    assert!(registry.get(tool_name).is_none(), "停用后插件工具应移除");

    // 幂等：再次停用仍返回 inactive。
    let (status, body) = send(
        app.clone(),
        request(
            "POST",
            "/api/harness/plugins/sample-plugin/deactivate",
            None,
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "inactive");

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn install_replays_contract_fixture() {
    let (app, service, _registry, root) = app_with_host(None).await;

    let fixture_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contracts/fixtures/http/plugins/001-install");
    let mut request_body: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture_dir.join("request.json")).expect("read request"),
    )
    .expect("request json");
    let expected: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture_dir.join("response.json")).expect("read response"),
    )
    .expect("response json");
    // fixture 的 sourcePath 为相对路径；替换为插件根目录内的真实文件绝对路径。
    request_body["sourcePath"] = Value::String(
        root.join("sample-plugin-0.1.0.jar")
            .to_string_lossy()
            .into_owned(),
    );

    let (status, body) = send(
        app.clone(),
        request(
            "POST",
            "/api/harness/plugins/install",
            Some(request_body.to_string()),
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, expected, "响应须与契约 fixture 一致");

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn install_outside_root_returns_invalid_request() {
    let (app, service, _registry, root) = app_with_host(None).await;
    let outside = root.parent().unwrap().join("dsh-p5-outside.jar");
    std::fs::write(&outside, b"evil").expect("write outside");

    let (status, body) = send(
        app.clone(),
        request(
            "POST",
            "/api/harness/plugins/install",
            Some(install_body(&outside)),
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_request");

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_file(&outside);
}

#[tokio::test]
async fn deactivate_unknown_plugin_returns_not_found() {
    let (app, service, _registry, root) = app_with_host(None).await;
    let (status, body) = send(
        app.clone(),
        request(
            "POST",
            "/api/harness/plugins/ghost/deactivate",
            None,
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "not_found");

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn token_is_required_when_configured() {
    let app = app_without_host(Some("secret"));
    // 缺 token
    let (status, body) = send(
        app.clone(),
        request("GET", "/api/harness/plugins", None, LOOPBACK, None),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "A0401");
    // 错 token
    let (status, body) = send(
        app.clone(),
        request("GET", "/api/harness/plugins", None, LOOPBACK, Some("wrong")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "A0401");
    // 正确 token → 通过鉴权，但未启用宿主 → 空数组
    let (status, body) = send(
        app.clone(),
        request(
            "GET",
            "/api/harness/plugins",
            None,
            LOOPBACK,
            Some("secret"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["code"], "00000");
    assert_eq!(body["data"], json!([]));
}

#[tokio::test]
async fn loopback_required_when_no_token() {
    let app = app_without_host(None);
    // 非回环 → 拒绝
    let (status, body) = send(
        app.clone(),
        request("GET", "/api/harness/plugins", None, NON_LOOPBACK, None),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "A0400");
    // 回环 → 通过鉴权
    let (status, _body) = send(
        app.clone(),
        request("GET", "/api/harness/plugins", None, LOOPBACK, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn unavailable_when_host_not_enabled() {
    let app = app_without_host(None);
    // install → unavailable
    let (status, body) = send(
        app.clone(),
        request(
            "POST",
            "/api/harness/plugins/install",
            Some(install_body(Path::new("/tmp/x.jar"))),
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["code"], "unavailable");
    // deactivate → unavailable
    let (status, body) = send(
        app.clone(),
        request(
            "POST",
            "/api/harness/plugins/sample-plugin/deactivate",
            None,
            LOOPBACK,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["code"], "unavailable");
    // list → 200 空列表
    let (status, body) = send(
        app.clone(),
        request("GET", "/api/harness/plugins", None, LOOPBACK, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["code"], "00000");
    assert_eq!(body["data"], json!([]));
}
