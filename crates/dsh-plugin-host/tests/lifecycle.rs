//! 插件生命周期集成测试：通过真实 MockHost 子进程验证
//! install → activate → tools/call → deactivate 全链路，以及重启对账。

use std::sync::Arc;
use std::time::Duration;

use dsh_domain::ToolRegistry;
use dsh_plugin_host::{
    HostConfig, InstallRequest, Manifest, Permissions, PluginHostConfig, PluginHostService,
    PromptSet, RuntimeType, sign_manifest,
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
async fn permission_manifest_gates_tools_and_arguments() {
    let root = temp_plugin_root("permissions");
    let source = root.join("demo.jar");
    std::fs::write(&source, b"mock").expect("write source");
    let manifest = Manifest {
        plugin_id: Some("demo".into()),
        plugin_version: Some("1.0.0".into()),
        permissions: Permissions {
            tools: vec!["now".into()],
            paths: Vec::new(),
            network: false,
        },
        signature: None,
    };
    std::fs::write(
        format!("{}.manifest.json", source.display()),
        serde_json::to_vec(&manifest).expect("manifest json"),
    )
    .expect("write manifest");

    let host = mock_config(&[]);
    let registry = Arc::new(ToolRegistry::default());
    let config = PluginHostConfig {
        plugin_root: root.clone(),
        enforce_permissions: true,
        ..Default::default()
    };
    let service =
        PluginHostService::start(&host, registry.clone(), Arc::new(PromptSet::new()), config)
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

    let tool = registry
        .get(&format!("plugin__{}__now", plugin_id()))
        .expect("allowed tool registered");
    let result = tool
        .call_async(json!({}))
        .expect("async")
        .await
        .expect("call");
    assert!(result.get("result").is_some());

    // 路径参数不在声明内 → 拒绝（不触达宿主）。
    let error = tool
        .call_async(json!({"path": "/etc/passwd"}))
        .expect("async")
        .await
        .expect_err("path denied");
    assert!(error.message().contains("permission denied"), "{error}");

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn empty_permissions_register_no_tools() {
    let root = temp_plugin_root("deny-all");
    let source = root.join("demo.jar");
    std::fs::write(&source, b"mock").expect("write source");
    std::fs::write(
        format!("{}.manifest.json", source.display()),
        br#"{"pluginId":"demo","pluginVersion":"1.0.0","permissions":{"tools":[]}}"#,
    )
    .expect("write manifest");

    let host = mock_config(&[]);
    let registry = Arc::new(ToolRegistry::default());
    let config = PluginHostConfig {
        plugin_root: root.clone(),
        enforce_permissions: true,
        ..Default::default()
    };
    let service =
        PluginHostService::start(&host, registry.clone(), Arc::new(PromptSet::new()), config)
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
    let status = service.activate(&plugin_id()).await.expect("activate");
    assert_eq!(status.tools, 0, "空权限不得注册任何插件工具");
    assert!(
        registry
            .get(&format!("plugin__{}__now", plugin_id()))
            .is_none()
    );

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn signature_required_rejects_unsigned_and_accepts_signed() {
    let root = temp_plugin_root("signature");
    let source = root.join("demo.jar");
    std::fs::write(&source, b"mock").expect("write source");

    let host = mock_config(&[]);
    let registry = Arc::new(ToolRegistry::default());
    let config = PluginHostConfig {
        plugin_root: root.clone(),
        require_signature: true,
        verify_keys: vec!["secret-key".into()],
        ..Default::default()
    };
    let service = PluginHostService::start(&host, registry, Arc::new(PromptSet::new()), config)
        .await
        .expect("start service");

    // 无清单 → 拒绝且记 failed。
    let error = service
        .install(InstallRequest {
            plugin_id: plugin_id(),
            display_name: None,
            plugin_version: "1.0.0".into(),
            runtime_type: RuntimeType::JavaNative,
            source_path: source.clone(),
            entrypoint: None,
        })
        .await
        .expect_err("unsigned manifest rejected");
    assert_eq!(error.code(), ErrorCode::InvalidRequest);
    let failed = service.list();
    assert_eq!(failed[0].state, PluginState::Failed);

    // 正确签名 → 安装成功。
    let mut manifest = Manifest {
        plugin_id: Some("demo".into()),
        plugin_version: Some("1.0.0".into()),
        permissions: Permissions {
            tools: vec!["now".into()],
            paths: Vec::new(),
            network: false,
        },
        signature: None,
    };
    let signature = sign_manifest(&manifest, "secret-key").expect("sign");
    manifest.signature = Some(signature);
    std::fs::write(
        format!("{}.manifest.json", source.display()),
        serde_json::to_vec(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
    let status = service
        .install(InstallRequest {
            plugin_id: plugin_id(),
            display_name: None,
            plugin_version: "1.0.0".into(),
            runtime_type: RuntimeType::JavaNative,
            source_path: source.clone(),
            entrypoint: None,
        })
        .await
        .expect("signed install");
    assert_eq!(status.state, PluginState::Installed);

    // 篡改清单 → 拒绝。
    let mut tampered = manifest;
    tampered.plugin_version = Some("1.0.1".into());
    std::fs::write(
        format!("{}.manifest.json", source.display()),
        serde_json::to_vec(&tampered).expect("tampered json"),
    )
    .expect("write tampered manifest");
    let error = service
        .install(InstallRequest {
            plugin_id: plugin_id(),
            display_name: None,
            plugin_version: "1.0.1".into(),
            runtime_type: RuntimeType::JavaNative,
            source_path: source.clone(),
            entrypoint: None,
        })
        .await
        .expect_err("tampered manifest rejected");
    assert!(error.message().contains("verification failed"), "{error}");

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn reload_reloads_manifest_without_affecting_other_plugins() {
    let root = temp_plugin_root("reload");
    let demo_source = root.join("demo.jar");
    let other_source = root.join("other.jar");
    std::fs::write(&demo_source, b"mock").expect("write demo");
    std::fs::write(&other_source, b"mock").expect("write other");
    let demo_manifest = |tools: &[&str]| {
        serde_json::json!({
            "pluginId": "demo",
            "pluginVersion": "1.0.0",
            "permissions": {"tools": tools},
        })
    };
    std::fs::write(
        format!("{}.manifest.json", demo_source.display()),
        serde_json::to_vec(&demo_manifest(&["now"])).expect("manifest"),
    )
    .expect("write demo manifest");
    std::fs::write(
        format!("{}.manifest.json", other_source.display()),
        r#"{"pluginId":"other","pluginVersion":"1.0.0","permissions":{"tools":["now"]}}"#,
    )
    .expect("write other manifest");

    let host = mock_config(&[]);
    let registry = Arc::new(ToolRegistry::default());
    let config = PluginHostConfig {
        plugin_root: root.clone(),
        enforce_permissions: true,
        ..Default::default()
    };
    let service =
        PluginHostService::start(&host, registry.clone(), Arc::new(PromptSet::new()), config)
            .await
            .expect("start service");
    for (id, source) in [("demo", &demo_source), ("other", &other_source)] {
        service
            .install(InstallRequest {
                plugin_id: PluginId::parse(id).expect("id"),
                display_name: None,
                plugin_version: "1.0.0".into(),
                runtime_type: RuntimeType::JavaNative,
                source_path: source.clone(),
                entrypoint: None,
            })
            .await
            .expect("install");
        service
            .activate(&PluginId::parse(id).expect("id"))
            .await
            .expect("activate");
    }
    let demo = PluginId::parse("demo").expect("id");
    let other = PluginId::parse("other").expect("id");
    let demo_tool = format!("plugin__{}__now", demo);
    let other_tool = format!("plugin__{}__now", other);
    assert!(registry.get(&demo_tool).is_some());
    assert!(registry.get(&other_tool).is_some());

    // 重载清单：demo 禁用全部工具；other 不受影响。
    std::fs::write(
        format!("{}.manifest.json", demo_source.display()),
        serde_json::to_vec(&demo_manifest(&[])).expect("manifest"),
    )
    .expect("rewrite manifest");
    let status = service.reload(&demo).await.expect("reload");
    assert_eq!(status.state, PluginState::Active);
    assert_eq!(status.tools, 0, "重载后按新清单生效");
    assert!(registry.get(&demo_tool).is_none());
    assert!(
        registry.get(&other_tool).is_some(),
        "其它插件工具不受重载影响"
    );

    service.shutdown().await.expect("shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn multiple_instances_route_plugins_independently() {
    let root = temp_plugin_root("multi-instance");
    let host = mock_config(&[]);
    let registry = Arc::new(ToolRegistry::default());
    let config = PluginHostConfig {
        plugin_root: root.clone(),
        instances: 2,
        ..Default::default()
    };
    let service =
        PluginHostService::start(&host, registry.clone(), Arc::new(PromptSet::new()), config)
            .await
            .expect("start service");
    assert_eq!(service.instances(), 2);

    // 寻找两个哈希到不同实例的插件 ID。
    let mut chosen: Vec<(PluginId, usize)> = Vec::new();
    for index in 0..64 {
        let id = PluginId::parse(format!("demo-{index}")).expect("id");
        let instance = service.instance_of(&id);
        if chosen.iter().all(|(_, existing)| *existing != instance) {
            chosen.push((id, instance));
            if chosen.len() == 2 {
                break;
            }
        }
    }
    assert_eq!(chosen.len(), 2, "应能覆盖两个实例");
    assert_ne!(chosen[0].1, chosen[1].1);

    for (id, _) in &chosen {
        let source = root.join(format!("{id}.jar"));
        std::fs::write(&source, b"mock").expect("write source");
        service
            .install(InstallRequest {
                plugin_id: id.clone(),
                display_name: None,
                plugin_version: "1.0.0".into(),
                runtime_type: RuntimeType::JavaNative,
                source_path: source,
                entrypoint: None,
            })
            .await
            .expect("install");
        let status = service.activate(id).await.expect("activate");
        assert_eq!(status.tools, 1);
    }
    assert_eq!(service.list().len(), 2);
    for (id, _) in &chosen {
        assert!(registry.get(&format!("plugin__{id}__now")).is_some());
    }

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
