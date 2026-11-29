//! PluginHook 集成测试：通过真实 MockHost 子进程验证 allow/deny 与超时 fail-open。

use std::sync::Arc;
use std::time::Duration;

use dsh_domain::{HookDecision, HookOutcome, ToolHook};
use dsh_plugin_host::{HostConfig, PluginHook, PluginHostClient};
use dsh_types::JsonValue;
use tokio::sync::RwLock;

fn mock_config(extra: &[&str]) -> HostConfig {
    HostConfig::new(env!("CARGO_BIN_EXE_dsh-plugin-host-mock"))
        .with_args(extra.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
}

async fn started_client(extra: &[&str]) -> Arc<RwLock<PluginHostClient>> {
    let client = PluginHostClient::start(&mock_config(extra))
        .await
        .expect("start host");
    client.initialize().await.expect("initialize");
    Arc::new(RwLock::new(client))
}

/// 在阻塞线程上调用同步 `before`（与 dsh-case 的调用方式一致）。
async fn before(hook: Arc<PluginHook>, tool: &str, args: JsonValue) -> HookOutcome {
    let tool = tool.to_owned();
    tokio::task::spawn_blocking(move || hook.before(&tool, &args))
        .await
        .expect("join hook")
}

async fn shutdown(client: Arc<RwLock<PluginHostClient>>) {
    let _ = client.write().await.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hook_allows_by_default_and_after_notifies() {
    let client = started_client(&[]).await;
    let hook = Arc::new(PluginHook::new(
        client.clone(),
        None,
        Duration::from_secs(2),
    ));

    let outcome = before(hook.clone(), "echo", serde_json::json!({})).await;
    assert!(!outcome.blocks(), "默认应放行");
    assert_eq!(outcome.decision, HookDecision::Allow);

    // POST 仅通知；返回 allow。
    let after = {
        let hook = hook.clone();
        tokio::task::spawn_blocking(move || hook.after("echo", &Ok(serde_json::json!({}))))
            .await
            .expect("join after")
    };
    assert_eq!(after.decision, HookDecision::Allow);

    shutdown(client).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hook_deny_blocks_tool_execution() {
    let client = started_client(&[]).await;
    let hook = Arc::new(PluginHook::new(
        client.clone(),
        None,
        Duration::from_secs(2),
    ));

    let outcome = before(hook, "echo", serde_json::json!({"deny": true})).await;
    assert!(outcome.blocks(), "deny 应阻断");
    assert_eq!(
        outcome.decision,
        HookDecision::Deny {
            reason: "requested by test".to_string()
        }
    );

    shutdown(client).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hook_timeout_fails_open() {
    // --ignore-hook：宿主收到 hooks/invoke 后不回包，触发超时。
    let client = started_client(&["--ignore-hook"]).await;
    let hook = Arc::new(PluginHook::new(
        client.clone(),
        None,
        Duration::from_millis(300),
    ));

    let start = std::time::Instant::now();
    let outcome = before(hook, "echo", serde_json::json!({})).await;
    let elapsed = start.elapsed();
    assert_eq!(
        outcome.decision,
        HookDecision::Allow,
        "超时须 fail-open 为放行"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "超时应快速返回: {elapsed:?}"
    );

    shutdown(client).await;
}
