//! 连接器 Provider 单测：取号解析、错误分类与凭据缺失。
//!
//! 用本地一次性 TCP 服务模拟厂商令牌端点，不访问外网；断言只覆盖
//! 「请求-响应 → 授予/诊断」映射，不校验日志与网络细节。

use std::time::SystemTime;

use dsh_domain::{ConnectorAccountPort, ConnectorConnection, ConnectorTokenGrant};
use dsh_infra::{
    DingTalkProvider, DingTalkSettings, FeishuProvider, FeishuSettings, NotionProvider,
    NotionSettings, WeComProvider, WeComSettings,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 启动一次性 HTTP 服务，返回 `(endpoint, handle)`。
async fn serve_once(
    status: &'static str,
    body: &'static str,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut buffer = [0u8; 8192];
        let _ = socket.read(&mut buffer).await;
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.flush().await;
    });
    (format!("http://{address}/token"), handle)
}

fn feishu(endpoint: String) -> FeishuProvider {
    FeishuProvider::new(FeishuSettings {
        app_id: Some("cli-app".to_owned()),
        app_secret: Some("secret".to_owned()),
        token_endpoint: endpoint,
    })
}

#[tokio::test]
async fn feishu_success_returns_expiring_grant() {
    let (endpoint, handle) = serve_once(
        "200 OK",
        r#"{"code":0,"msg":"ok","tenant_access_token":"t-123","expire":7200}"#,
    )
    .await;
    let connection = feishu(endpoint).connect().await.expect("connect");
    handle.await.expect("server");
    match connection {
        ConnectorConnection::Authorized(grant) => {
            assert_eq!(grant.access_token(), "t-123");
            assert!(grant.refresh_token().is_none());
            assert!(grant.expires_at().is_some(), "expire=7200 应产生到期时间");
            assert!(!grant.is_expired(SystemTime::now()));
        }
        other => panic!("unexpected connection: {other:?}"),
    }
}

#[tokio::test]
async fn feishu_rejection_is_not_retryable() {
    let (endpoint, handle) = serve_once("200 OK", r#"{"code":10003,"msg":"invalid param"}"#).await;
    let error = match feishu(endpoint).connect().await {
        Ok(connection) => panic!("expected rejection, got {connection:?}"),
        Err(error) => error,
    };
    handle.await.expect("server");
    assert_eq!(error.code, "FEISHU_TOKEN_REJECTED");
    assert!(!error.retryable);
    assert!(error.message.contains("10003"));
    assert!(!error.message.contains("secret"), "诊断不得包含凭据");
}

#[tokio::test]
async fn providers_without_credentials_report_diagnostic() {
    let feishu_error = match FeishuProvider::new(FeishuSettings::default())
        .connect()
        .await
    {
        Ok(_) => panic!("expected credentials diagnostic"),
        Err(error) => error,
    };
    assert_eq!(feishu_error.code, "FEISHU_CREDENTIALS_REQUIRED");

    let wecom_error = match WeComProvider::new(WeComSettings::default()).connect().await {
        Ok(_) => panic!("expected credentials diagnostic"),
        Err(error) => error,
    };
    assert_eq!(wecom_error.code, "WECOM_CREDENTIALS_REQUIRED");

    let dingtalk_error = match DingTalkProvider::new(DingTalkSettings::default())
        .connect()
        .await
    {
        Ok(_) => panic!("expected credentials diagnostic"),
        Err(error) => error,
    };
    assert_eq!(dingtalk_error.code, "DINGTALK_CREDENTIALS_REQUIRED");
}

#[tokio::test]
async fn notion_connect_returns_authorization_url_with_state() {
    let provider = NotionProvider::new(NotionSettings {
        client_id: Some("notion-client".to_owned()),
        client_secret: Some("notion-secret".to_owned()),
        ..NotionSettings::default()
    });
    match provider.connect().await.expect("connect") {
        ConnectorConnection::AuthorizationRequired {
            authorization_url,
            authorization_state,
        } => {
            assert!(authorization_url.starts_with("https://api.notion.com/v1/oauth/authorize?"));
            assert!(authorization_url.contains("response_type=code"));
            assert!(authorization_url.contains("owner=user"));
            assert!(!authorization_state.trim().is_empty());
            assert!(authorization_url.contains(&authorization_state));
        }
        other => panic!("unexpected connection: {other:?}"),
    }
}

#[tokio::test]
async fn feishu_refresh_reauths_with_application_credentials() {
    let (endpoint, handle) = serve_once(
        "200 OK",
        r#"{"code":0,"msg":"ok","tenant_access_token":"t-456","expire":7200}"#,
    )
    .await;
    let provider = feishu(endpoint);
    let refreshed: ConnectorTokenGrant = {
        let empty = ConnectorTokenGrant::new("", None, 0);
        match provider.refresh(&empty).await.expect("refresh") {
            ConnectorConnection::Authorized(grant) => grant,
            other => panic!("unexpected connection: {other:?}"),
        }
    };
    handle.await.expect("server");
    assert_eq!(refreshed.access_token(), "t-456");
}

#[tokio::test]
async fn feishu_unparseable_response_is_retryable_fetch_failure() {
    let (endpoint, handle) = serve_once("200 OK", "<html>gateway timeout</html>").await;
    let error = match feishu(endpoint).connect().await {
        Ok(connection) => panic!("expected fetch failure, got {connection:?}"),
        Err(error) => error,
    };
    handle.await.expect("server");
    assert_eq!(error.code, "FEISHU_TOKEN_FETCH_FAILED");
    assert!(
        error.retryable,
        "与 Java 一致：响应不可解析按可重试取号失败处理"
    );
}
