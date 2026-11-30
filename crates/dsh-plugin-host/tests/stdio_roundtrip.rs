//! 通过真实子进程验证 stdio JSON-RPC 往返。

use std::sync::Arc;
use std::time::Duration;

use dsh_plugin_host::{HostConfig, PluginHostClient};
use dsh_types::ErrorCode;
use serde_json::json;

fn mock_config(extra: &[&str]) -> HostConfig {
    HostConfig::new(env!("CARGO_BIN_EXE_dsh-plugin-host-mock"))
        .with_args(extra.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
}

#[tokio::test]
async fn handshake_and_tool_call_round_trip() {
    let mut client = PluginHostClient::start(&mock_config(&[]))
        .await
        .expect("start host");
    let info = client.initialize().await.expect("initialize");
    assert_eq!(info.protocol_version, "dsh-plugin-host/1");
    assert!(info.supports("tools"));
    assert!(info.supports("hooks"));

    let listed = client
        .call("tools/list", json!({}), Duration::from_secs(2))
        .await
        .expect("tools/list");
    assert_eq!(listed["tools"][0]["name"], "now");

    let called = client
        .call(
            "tools/call",
            json!({"name": "now", "arguments": {}}),
            Duration::from_secs(2),
        )
        .await
        .expect("tools/call");
    assert_eq!(called["content"][0]["text"], "2026-11-27T00:00:00Z");
    assert_eq!(called["isError"], false);

    client.shutdown().await.expect("shutdown");
    assert!(!client.is_alive());
}

#[tokio::test]
async fn args_are_passed_without_shell_splitting() {
    let config = mock_config(&["a b", "$HOME", "x;y"]);
    let client = PluginHostClient::start(&config).await.expect("start host");

    let raw = client
        .call(
            "initialize",
            json!({
                "protocolVersion": "dsh-plugin-host/1",
                "clientInfo": {"name": "test", "version": "0"},
            }),
            Duration::from_secs(2),
        )
        .await
        .expect("initialize");

    assert_eq!(raw["args"][0], "a b", "含空格的参数不被拆分");
    assert_eq!(raw["args"][1], "$HOME", "变量不被 shell 展开");
    assert_eq!(raw["args"][2], "x;y", "分号不触发命令拼接");
}

#[tokio::test]
async fn concurrent_calls_stay_correlated() {
    let client = Arc::new(
        PluginHostClient::start(&mock_config(&[]))
            .await
            .expect("start host"),
    );
    client.initialize().await.expect("initialize");

    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let client = Arc::clone(&client);
        tasks.spawn(async move {
            client
                .call(
                    "tools/call",
                    json!({"name": "now", "arguments": {}}),
                    Duration::from_secs(2),
                )
                .await
        });
    }
    let mut succeeded = 0;
    while let Some(result) = tasks.join_next().await {
        if result.expect("join").is_ok() {
            succeeded += 1;
        }
    }
    assert_eq!(succeeded, 8, "并发响应不得错配或丢失");
    assert!(client.is_alive());
}

#[tokio::test]
async fn timeout_keeps_client_usable() {
    let config = mock_config(&["--ignore-call"]);
    let mut client = PluginHostClient::start(&config).await.expect("start host");
    client.initialize().await.expect("initialize");

    let error = client
        .call(
            "tools/call",
            json!({"name": "now", "arguments": {}}),
            Duration::from_millis(150),
        )
        .await
        .expect_err("should time out");
    assert_eq!(error.code(), ErrorCode::Timeout);
    assert!(client.is_alive(), "超时不应终止宿主");

    let listed = client
        .call("tools/list", json!({}), Duration::from_secs(2))
        .await
        .expect("client still usable after timeout");
    assert!(listed["tools"].is_array());
    let _ = client.shutdown().await;
}

#[tokio::test]
async fn host_crash_fails_calls_and_marks_dead() {
    let config = mock_config(&["--exit-on-call"]);
    let client = PluginHostClient::start(&config).await.expect("start host");
    client.initialize().await.expect("initialize");

    let error = client
        .call(
            "tools/call",
            json!({"name": "now", "arguments": {}}),
            Duration::from_secs(2),
        )
        .await
        .expect_err("host process exited");
    assert_eq!(error.code(), ErrorCode::Unavailable);

    for _ in 0..50 {
        if !client.is_alive() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!client.is_alive(), "读到 EOF 后应标记不可用");

    let error = client
        .call("tools/list", json!({}), Duration::from_secs(1))
        .await
        .expect_err("host is gone");
    assert_eq!(error.code(), ErrorCode::Unavailable);
}
