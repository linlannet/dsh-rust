//! 连接器账号状态机测试：过期被动刷新、回调 state 校验、登出清理与注册约束。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use dsh_case::ConnectorAccounts;
use dsh_domain::{
    BoxFuture, ConnectorAccountError, ConnectorAccountPort, ConnectorAccountRegistry,
    ConnectorAccountService, ConnectorConnection, ConnectorTokenCache, ConnectorTokenGrant,
};
use dsh_infra::AesGcmTokenCache;
use dsh_types::{Error, ErrorCode};

/// 可配置的假 Provider。
struct FakeConnector {
    id: &'static str,
    oauth: bool,
    refresh_calls: Arc<AtomicUsize>,
}

impl FakeConnector {
    fn new(id: &'static str, oauth: bool) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                id,
                oauth,
                refresh_calls: Arc::clone(&calls),
            },
            calls,
        )
    }
}

impl ConnectorAccountPort for FakeConnector {
    fn connector_id(&self) -> &str {
        self.id
    }

    fn connect(&self) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        let id = self.id;
        let oauth = self.oauth;
        Box::pin(async move {
            if oauth {
                Ok(ConnectorConnection::AuthorizationRequired {
                    authorization_url: format!("https://example.test/{id}/authorize"),
                    authorization_state: format!("state-{id}"),
                })
            } else {
                // 1 秒后过期，便于验证被动刷新分支。
                Ok(ConnectorConnection::Authorized(ConnectorTokenGrant::new(
                    "expiring-token",
                    None,
                    1,
                )))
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
        self.refresh_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            Ok(ConnectorConnection::Authorized(ConnectorTokenGrant::new(
                "refreshed-token",
                None,
                3_600,
            )))
        })
    }
}

fn service(
    providers: Vec<Arc<dyn ConnectorAccountPort>>,
    cache: Arc<dyn ConnectorTokenCache>,
) -> ConnectorAccounts {
    let registry = ConnectorAccountRegistry::new();
    for provider in providers {
        registry.register(provider).expect("register provider");
    }
    ConnectorAccounts::new(Arc::new(ConnectorAccountService::new(
        Arc::new(registry),
        cache,
    )))
}

#[tokio::test]
async fn expired_grant_is_refreshed_passively() {
    let (provider, refresh_calls) = FakeConnector::new("expiring", false);
    let accounts = service(
        vec![Arc::new(provider)],
        Arc::new(AesGcmTokenCache::generated()),
    );
    let connected = accounts.connect("expiring").await.expect("connect");
    assert_eq!(connected.state.as_str(), "CONNECTED");
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 0);

    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let refreshed = accounts.account("expiring").await.expect("status");
    assert_eq!(refreshed.state.as_str(), "CONNECTED");
    assert!(refreshed.connected);
    assert_eq!(
        refresh_calls.load(Ordering::SeqCst),
        1,
        "过期授予应在读取状态时被动刷新一次"
    );
}

#[tokio::test]
async fn refresh_without_grant_reports_not_connected() {
    let (provider, _) = FakeConnector::new("idle", false);
    let accounts = service(
        vec![Arc::new(provider)],
        Arc::new(AesGcmTokenCache::generated()),
    );
    let status = accounts.refresh("idle").await.expect("refresh");
    assert_eq!(status.state.as_str(), "ERROR");
    assert_eq!(
        status.diagnostic.map(|item| item.code).as_deref(),
        Some("NOT_CONNECTED")
    );
}

#[tokio::test]
async fn oauth_state_mismatch_blocks_token_exchange() {
    let (provider, _) = FakeConnector::new("oauthconn", true);
    let cache = Arc::new(AesGcmTokenCache::generated());
    let accounts = service(vec![Arc::new(provider)], cache.clone());
    accounts.connect("oauthconn").await.expect("connect");

    let status = accounts
        .complete_authorization("oauthconn", "code-1", "wrong-state")
        .await
        .expect("callback");
    assert_eq!(status.state.as_str(), "ERROR");
    assert_eq!(
        status.diagnostic.map(|item| item.code).as_deref(),
        Some("AUTHORIZATION_STATE_MISMATCH")
    );
    assert!(
        cache.find("oauthconn").expect("cache read").is_none(),
        "state 不匹配时不得写入令牌"
    );
}

#[tokio::test]
async fn disconnect_clears_cached_grant() {
    let (provider, _) = FakeConnector::new("oauthconn", true);
    let cache = Arc::new(AesGcmTokenCache::generated());
    let accounts = service(vec![Arc::new(provider)], cache.clone());
    accounts.connect("oauthconn").await.expect("connect");
    accounts
        .complete_authorization("oauthconn", "code-1", "state-oauthconn")
        .await
        .expect("callback");
    assert!(cache.find("oauthconn").expect("cache read").is_some());

    let status = accounts.disconnect("oauthconn").await.expect("disconnect");
    assert_eq!(status.state.as_str(), "DISCONNECTED");
    assert!(cache.find("oauthconn").expect("cache read").is_none());
}

#[tokio::test]
async fn token_cache_roundtrip_is_encrypted() {
    let cache = AesGcmTokenCache::from_key(Some("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY"))
        .expect("key");
    let grant = ConnectorTokenGrant::new("plain-secret-token", Some("refresh".to_owned()), 600);
    cache.save("feishu", grant).expect("save");

    let found = cache.find("feishu").expect("find").expect("grant");
    assert_eq!(found.access_token(), "plain-secret-token");
    assert_eq!(found.refresh_token(), Some("refresh"));
    assert!(
        !format!("{found:?}").contains("plain-secret-token"),
        "Debug 输出必须脱敏"
    );

    // AAD 绑定 connectorId：换 id 读取拿不到同一授予。
    assert!(cache.find("wecom").expect("find").is_none());
    cache.remove("feishu").expect("remove");
    assert!(cache.find("feishu").expect("find").is_none());
}

#[test]
fn registry_rejects_duplicate_and_invalid_ids() {
    let (provider, _) = FakeConnector::new("dup", false);
    let registry = ConnectorAccountRegistry::new();
    registry.register(Arc::new(provider)).expect("first");
    let (duplicate, _) = FakeConnector::new("dup", false);
    assert!(
        registry.register(Arc::new(duplicate)).is_err(),
        "重复 connectorId 应被拒绝"
    );

    let (invalid, _) = FakeConnector::new("Bad Id", false);
    assert!(
        registry.register(Arc::new(invalid)).is_err(),
        "非法 connectorId 应被拒绝"
    );
}

/// 缓存整体不可用：与 Java 一致折叠为可诊断状态，而不是把 500 抛给桌面。
struct BrokenCache;

impl ConnectorTokenCache for BrokenCache {
    fn save(&self, _connector_id: &str, _grant: ConnectorTokenGrant) -> Result<(), Error> {
        Err(Error::new(ErrorCode::Internal, "cache down"))
    }

    fn find(&self, _connector_id: &str) -> Result<Option<ConnectorTokenGrant>, Error> {
        Err(Error::new(ErrorCode::Internal, "cache down"))
    }

    fn remove(&self, _connector_id: &str) -> Result<(), Error> {
        Err(Error::new(ErrorCode::Internal, "cache down"))
    }
}

#[tokio::test]
async fn cache_failure_degrades_to_error_status() {
    let (provider, _) = FakeConnector::new("unstable", false);
    let accounts = service(vec![Arc::new(provider)], Arc::new(BrokenCache));

    let status = accounts.connect("unstable").await.expect("connect");
    assert_eq!(status.state.as_str(), "ERROR");
    assert_eq!(
        status.diagnostic.map(|item| item.code).as_deref(),
        Some("CONNECT_FAILED")
    );

    let status = accounts.account("unstable").await.expect("status");
    assert_eq!(status.state.as_str(), "ERROR");
    assert_eq!(
        status.diagnostic.map(|item| item.code).as_deref(),
        Some("TOKEN_CACHE_UNAVAILABLE")
    );
}
