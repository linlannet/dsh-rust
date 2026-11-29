//! 宿主监督器集成测试：真实 MockHost 退出后的退避重启与放弃策略。

use std::sync::Arc;
use std::time::Duration;

use dsh_domain::ToolRegistry;
use dsh_plugin_host::{
    BackoffPolicy, HostConfig, PluginHostConfig, PluginHostService, PluginHostSupervisor, PromptSet,
};
use serde_json::json;

fn mock(extra: &[&str]) -> HostConfig {
    HostConfig::new(env!("CARGO_BIN_EXE_dsh-plugin-host-mock"))
        .with_args(extra.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
}

async fn service_for(host: &HostConfig) -> Arc<PluginHostService> {
    Arc::new(
        PluginHostService::start(
            host,
            Arc::new(ToolRegistry::default()),
            Arc::new(PromptSet::new()),
            PluginHostConfig::default(),
        )
        .await
        .expect("start service"),
    )
}

fn fast_policy(max_attempts: u32) -> BackoffPolicy {
    BackoffPolicy {
        initial: Duration::from_millis(20),
        max: Duration::from_millis(50),
        max_attempts,
    }
}

async fn eventually<F, Fut>(mut check: F, label: &str)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..200 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("condition not met in time: {label}");
}

#[tokio::test]
async fn restarts_host_after_unexpected_exit() {
    // `--exit-on-call`：宿主收到 tools/call 后直接退出，模拟崩溃。
    let host = mock(&["--exit-on-call"]);
    let service = service_for(&host).await;
    let supervisor = PluginHostSupervisor::new(
        Arc::clone(&service),
        host.clone(),
        fast_policy(5),
        Duration::from_millis(20),
    )
    .start()
    .await;

    // 触发宿主退出。
    {
        let client = service.client();
        let guard = client.read().await;
        let _ = guard
            .call(
                "tools/call",
                json!({"name": "now", "arguments": {}}),
                Duration::from_millis(300),
            )
            .await;
    }

    eventually(
        || {
            let supervisor = Arc::clone(&supervisor);
            async move { supervisor.restarts() >= 1 }
        },
        "supervisor restarts host",
    )
    .await;
    assert!(service.is_alive().await, "重启后宿主应可用");
    assert!(!supervisor.stopped(), "成功后不进入停止态");

    supervisor.shutdown().await;
    let _ = service.shutdown_gracefully(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn stops_after_consecutive_failures() {
    let service = service_for(&mock(&[])).await;
    let supervisor = PluginHostSupervisor::new(
        Arc::clone(&service),
        // 指向不存在路径，保证每次重连都失败。
        HostConfig::new("/nonexistent/dsh-plugin-host"),
        fast_policy(3),
        Duration::from_millis(20),
    )
    .start()
    .await;

    // 主动关闭使宿主不可用，监督器随即尝试重连并连续失败。
    service.shutdown().await.expect("shutdown service");

    eventually(
        || {
            let supervisor = Arc::clone(&supervisor);
            async move { supervisor.stopped() }
        },
        "supervisor gives up",
    )
    .await;
    assert_eq!(supervisor.restarts(), 0, "失败期间不得记录成功重启");

    supervisor.shutdown().await;
}
