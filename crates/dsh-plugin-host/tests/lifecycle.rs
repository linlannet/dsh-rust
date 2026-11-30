//! 插件生命周期集成测试：通过真实 MockHost 子进程验证
//! install → activate → tools/call → deactivate 全链路，以及重启对账。

use std::sync::Arc;
use std::time::Duration;

use dsh_domain::ToolRegistry;
use dsh_plugin_host::{
    HostConfig, InstallRequest, PluginHostConfig, PluginHostService, PromptSet, RuntimeType,
};
use dsh_types::{ErrorCode, PluginId, PluginState};
use serde_json::json;

fn mock_config(extra: &[&str]) -> HostConfig {
    HostConfig::new(env!("CARGO_BIN_EXE_dsh-plugin-host-mock"))
        .with_args(extra.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
}

fn plugin_id() -> PluginId {
    PluginId::parse("demo").expect("plugin id")
}

/// 在系统临时目录下创建一个唯一的插件根目录，并返回其路径。
fn temp_plugin_root(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("dsh-p4-lifecycle-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create plugin root");
    dir
}

async fn eventually<F, Fut>(mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..50 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("condition not met in time");
}

#[tokio::test]
async fn install_activate_call_deactivate_round_trip() {
    let root = temp_plugin_root("roundtrip");
    let source = root.join("demo.jar");
    std::fs::write(&source, b"mock").expect("write source");
    let state_file = root.join("state.json");

    let host = mock_config(&["--state-file", state_file.to_str().unwrap()]);
    let registry = Arc::new(ToolRegistry::default());
    let prompts = Arc::new(PromptSet::new());
    let config = PluginHostConfig {
        plugin_root: root.clone(),
        ..Default::default()
    };
    let service = PluginHostService::start(&host, registry.clone(), prompts.clone(), config)
        .await
        .expect("start service");

    // install
    let status = service
        .install(InstallRequest {
            plugin_id: plugin_id(),
            display_name: Some("Demo".into()),
            plugin_version: "1.0.0".into(),
            runtime_type: RuntimeType::JavaNative,
            source_path: source.clone(),
            entrypoint: Some("com.demo.Main".into()),
        })
        .await
        .expect("install");
    assert_eq!(status.state, PluginState::Installed);
    assert_eq!(status.version, "1.0.0");

    // activate → 工具注册
    let status = service.activate(&plugin_id()).await.expect("activate");
    assert_eq!(status.state, PluginState::Active);
    assert_eq!(status.tools, 1);

    let tool_name = format!("plugin__{}__now", plugin_id());
    let tool = registry
        .get(&tool_name)
        .expect("plugin tool should be registered");

    // 直接调用 call_async
    let future = tool.call_async(json!({})).expect("async tool");
    let result = future.await.expect("tool call");
    assert!(
        result["result"]
            .as_str()
            .expect("result text")
            .contains("2026-11-27")
    );

    // activate 推送的 prompts/register 通知被消费（异步，轮询）
    eventually(|| async { prompts.merge().is_some() }).await;
    assert!(prompts.merge().expect("prompt").contains("plugin powers"));

    // deactivate → 工具移除、幂等
    let status = service.deactivate(&plugin_id()).await.expect("deactivate");
    assert_eq!(status.state, PluginState::Inactive);
    assert!(
        registry.get(&tool_name).is_none(),
        "tool removed on deactivate"
    );

    let status = service
        .deactivate(&plugin_id())
        .await
        .expect("deactivate again");
    assert_eq!(status.state, PluginState::Inactive);

    let list = service.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].plugin_id, plugin_id());

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn source_path_outside_root_is_rejected() {
    let root = temp_plugin_root("outside");
    let outside = root.parent().unwrap().join("dsh-p4-evil-outside.jar");
    std::fs::write(&outside, b"evil").expect("write outside");

    let host = mock_config(&[]);
    let registry = Arc::new(ToolRegistry::default());
    let prompts = Arc::new(PromptSet::new());
    let config = PluginHostConfig {
        plugin_root: root.clone(),
        ..Default::default()
    };
    let service = PluginHostService::start(&host, registry.clone(), prompts.clone(), config)
        .await
        .expect("start service");

    let error = service
        .install(InstallRequest {
            plugin_id: plugin_id(),
            display_name: None,
            plugin_version: "1.0.0".into(),
            runtime_type: RuntimeType::NodeBridge,
            source_path: outside.clone(),
            entrypoint: None,
        })
        .await
        .expect_err("outside source must be rejected");
    assert_eq!(error.code(), ErrorCode::InvalidRequest);

    // 宿主未收到 install：状态列表为空
    assert!(service.list().is_empty());

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_file(&outside);
}

#[tokio::test]
async fn activate_unknown_plugin_returns_not_found() {
    let root = temp_plugin_root("unknown");
    let host = mock_config(&[]);
    let registry = Arc::new(ToolRegistry::default());
    let prompts = Arc::new(PromptSet::new());
    let config = PluginHostConfig {
        plugin_root: root.clone(),
        ..Default::default()
    };
    let service = PluginHostService::start(&host, registry, prompts, config)
        .await
        .expect("start service");

    let error = service
        .activate(&plugin_id())
        .await
        .expect_err("unknown plugin must be rejected");
    assert_eq!(error.code(), ErrorCode::NotFound);

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn reconnect_reconcile_restores_tools_after_restart() {
    let root = temp_plugin_root("reconnect");
    let source = root.join("demo.jar");
    std::fs::write(&source, b"mock").expect("write source");
    let state_file = root.join("state.json");

    let host = mock_config(&["--state-file", state_file.to_str().unwrap()]);
    let registry = Arc::new(ToolRegistry::default());
    let prompts = Arc::new(PromptSet::new());
    let config = PluginHostConfig {
        plugin_root: root.clone(),
        ..Default::default()
    };
    let service = PluginHostService::start(&host, registry.clone(), prompts.clone(), config)
        .await
        .expect("start service");

    service
        .install(InstallRequest {
            plugin_id: plugin_id(),
            display_name: None,
            plugin_version: "1.0.0".into(),
            runtime_type: RuntimeType::JavaNative,
            source_path: source.clone(),
            entrypoint: None,
        })
        .await
        .expect("install");
    service.activate(&plugin_id()).await.expect("activate");

    let tool_name = format!("plugin__{}__now", plugin_id());
    assert!(
        registry.get(&tool_name).is_some(),
        "tool present before restart"
    );

    // 模拟宿主重启：重新连接同一 state-file，对账恢复
    service
        .reconnect_with(&host)
        .await
        .expect("reconnect and reconcile");

    assert!(
        registry.get(&tool_name).is_some(),
        "tool restored after restart"
    );
    let list = service.list();
    let demo = list
        .iter()
        .find(|status| status.plugin_id == plugin_id())
        .expect("demo plugin in list");
    assert_eq!(demo.state, PluginState::Active);

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}
