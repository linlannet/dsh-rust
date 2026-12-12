//! 连接器账号领域：账号端口、令牌授予、注册表与统一状态机。
//!
//! 设计约束（与 dsh-java 0.2.3 `ConnectorAccountService` 对齐）：
//! - 令牌只经 [`ConnectorTokenGrant`] 在端口与密文缓存之间流转，状态快照永不包含令牌；
//! - OAuth 回调只接受一次性 `code`/`state`，`state` 由服务端校验并 10 分钟内有效；
//! - 读取状态时被动刷新已过期授予，无本地授予时不伪报已连接；
//! - 所有第三方错误都折叠为可诊断的 [`ConnectorDiagnostic`]，不透传原始响应体。

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use dsh_types::{
    ConnectorAccountState, ConnectorAccountStatus, ConnectorDiagnostic, Error, ErrorCode,
};

use crate::model::BoxFuture;

/// OAuth 待授权状态的有效期。
const AUTHORIZATION_TTL: Duration = Duration::from_secs(600);

/// 连接器账号端口错误：分类、可展示消息与是否可重试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectorAccountError {
    /// 稳定错误码，如 `FEISHU_CREDENTIALS_REQUIRED`。
    pub code: String,
    /// 可安全展示的消息（不得包含凭据）。
    pub message: String,
    /// 是否可通过重试恢复。
    pub retryable: bool,
}

impl ConnectorAccountError {
    /// 构造错误。
    pub fn new(code: impl Into<String>, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable,
        }
    }
}

impl fmt::Display for ConnectorAccountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ConnectorAccountError {}

/// 服务端令牌授予；`Debug` 已脱敏，禁止写入日志或状态快照。
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectorTokenGrant {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: Option<SystemTime>,
}

impl ConnectorTokenGrant {
    /// 构造授予；`expires_in_seconds <= 0` 表示无到期时间。
    pub fn new(
        access_token: impl Into<String>,
        refresh_token: Option<String>,
        expires_in_seconds: i64,
    ) -> Self {
        Self {
            access_token: access_token.into(),
            refresh_token: refresh_token.filter(|token| !token.trim().is_empty()),
            expires_at: (expires_in_seconds > 0)
                .then(|| SystemTime::now() + Duration::from_secs(expires_in_seconds as u64)),
        }
    }

    /// 由绝对到期时间重建授予（密文缓存反序列化用）。
    pub fn from_expiry(
        access_token: impl Into<String>,
        refresh_token: Option<String>,
        expires_at: Option<SystemTime>,
    ) -> Self {
        Self {
            access_token: access_token.into(),
            refresh_token: refresh_token.filter(|token| !token.trim().is_empty()),
            expires_at,
        }
    }

    /// 访问令牌（仅供端口与 MCP 桥接使用）。
    pub fn access_token(&self) -> &str {
        &self.access_token
    }

    /// 刷新令牌。
    pub fn refresh_token(&self) -> Option<&str> {
        self.refresh_token.as_deref()
    }

    /// 到期时间；`None` 表示不过期。
    pub fn expires_at(&self) -> Option<SystemTime> {
        self.expires_at
    }

    /// 是否已在 `now` 之前到期。
    pub fn is_expired(&self, now: SystemTime) -> bool {
        self.expires_at.is_some_and(|expires_at| expires_at <= now)
    }

    /// 厂商未返回新 refresh_token 时沿用旧值。
    pub fn with_fallback_refresh_token(mut self, previous: Option<&str>) -> Self {
        if self.refresh_token.is_none() {
            self.refresh_token = previous
                .filter(|token| !token.trim().is_empty())
                .map(str::to_owned);
        }
        self
    }
}

impl fmt::Debug for ConnectorTokenGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectorTokenGrant")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// 端口返回：已授权（含授予），或需要用户跳转授权地址。
#[derive(Debug)]
pub enum ConnectorConnection {
    /// 已取得令牌。
    Authorized(ConnectorTokenGrant),
    /// 需要用户在浏览器完成 OAuth。
    AuthorizationRequired {
        /// 授权地址。
        authorization_url: String,
        /// 一次性 state。
        authorization_state: String,
    },
}

/// 服务端账号端口：由各渠道适配器实现，凭据与 OAuth 客户端配置均留在服务端。
pub trait ConnectorAccountPort: Send + Sync {
    /// 连接器标识（小写字母/数字/点/下划线/连字符）。
    fn connector_id(&self) -> &str;

    /// 发起连接或再次授权；已连接状态下同样允许调用。
    fn connect(&self) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>>;

    /// 用一次性 OAuth 回调参数换取令牌；默认明确表示不支持。
    fn complete_authorization(
        &self,
        _code: &str,
        _state: &str,
    ) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        Box::pin(async {
            Err(ConnectorAccountError::new(
                "OAUTH_UNSUPPORTED",
                "该连接器不支持 OAuth 授权",
                false,
            ))
        })
    }

    /// 刷新现有授予；默认明确表示不支持，不伪造成功状态。
    fn refresh(
        &self,
        _current: &ConnectorTokenGrant,
    ) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        Box::pin(async {
            Err(ConnectorAccountError::new(
                "REFRESH_UNSUPPORTED",
                "该连接器不支持被动刷新，请重新授权",
                false,
            ))
        })
    }

    /// 可选的远端吊销；本地密文缓存无论远端结果如何都会清理。
    fn disconnect(
        &self,
        _current: &ConnectorTokenGrant,
    ) -> BoxFuture<'_, Result<(), ConnectorAccountError>> {
        Box::pin(async { Ok(()) })
    }
}

/// 服务端令牌缓存端口：实现方决定加密与存储方式，读出错用 `Error` 上报。
pub trait ConnectorTokenCache: Send + Sync {
    /// 写入或覆盖授予。
    fn save(&self, connector_id: &str, grant: ConnectorTokenGrant) -> Result<(), Error>;

    /// 读取授予；无记录返回 `Ok(None)`。
    fn find(&self, connector_id: &str) -> Result<Option<ConnectorTokenGrant>, Error>;

    /// 删除授予（幂等）。
    fn remove(&self, connector_id: &str) -> Result<(), Error>;
}

/// 连接器标识校验：`[a-z0-9][a-z0-9._-]*`。
pub fn validate_connector_id(connector_id: &str) -> bool {
    let mut chars = connector_id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// Provider 与状态快照的进程内注册表（按 connectorId 字典序）。
#[derive(Default)]
pub struct ConnectorAccountRegistry {
    providers: RwLock<BTreeMap<String, Arc<dyn ConnectorAccountPort>>>,
    statuses: RwLock<HashMap<String, ConnectorAccountStatus>>,
}

impl ConnectorAccountRegistry {
    /// 空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册 Provider；重复 connectorId 返回 `A0400`。
    pub fn register(&self, provider: Arc<dyn ConnectorAccountPort>) -> Result<(), Error> {
        let connector_id = provider.connector_id().to_owned();
        if !validate_connector_id(&connector_id) {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                format!(
                    "connectorId must contain only lowercase letters, digits, dot, underscore or dash: {connector_id}"
                ),
            ));
        }
        let mut providers = self
            .providers
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if providers.contains_key(&connector_id) {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                format!("connector account provider already registered: {connector_id}"),
            ));
        }
        providers.insert(connector_id, provider);
        Ok(())
    }

    /// 查找并要求已注册；未注册返回 `A0400`。
    pub fn require(&self, connector_id: &str) -> Result<Arc<dyn ConnectorAccountPort>, Error> {
        if !validate_connector_id(connector_id) {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                format!("invalid connectorId: {connector_id}"),
            ));
        }
        self.providers
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(connector_id)
            .cloned()
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::InvalidRequest,
                    format!("connector account provider not registered: {connector_id}"),
                )
            })
    }

    /// 已注册 connectorId（字典序）。
    pub fn connector_ids(&self) -> Vec<String> {
        self.providers
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    /// 已注册 Provider 数量（启动日志用）。
    pub fn len(&self) -> usize {
        self.providers
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// 是否没有任何已注册 Provider。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 状态快照。
    fn find_status(&self, connector_id: &str) -> Option<ConnectorAccountStatus> {
        self.statuses
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(connector_id)
            .cloned()
    }

    /// 覆盖状态快照。
    fn save_status(&self, status: &ConnectorAccountStatus) {
        self.statuses
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(status.connector_id.clone(), status.clone());
    }
}

/// 待完成的 OAuth 授权（一次性 state + 到期时间）。
#[derive(Clone)]
struct PendingAuthorization {
    state: String,
    expires_at: SystemTime,
}

/// 统一连接、OAuth 回调、断开、刷新与分类诊断。
pub struct ConnectorAccountService {
    registry: Arc<ConnectorAccountRegistry>,
    token_cache: Arc<dyn ConnectorTokenCache>,
    pending: Mutex<HashMap<String, PendingAuthorization>>,
}

impl ConnectorAccountService {
    /// 由注册表与令牌缓存装配。
    pub fn new(
        registry: Arc<ConnectorAccountRegistry>,
        token_cache: Arc<dyn ConnectorTokenCache>,
    ) -> Self {
        Self {
            registry,
            token_cache,
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// 注册表（列表与诊断用）。
    pub fn registry(&self) -> &Arc<ConnectorAccountRegistry> {
        &self.registry
    }

    /// 发起首次连接或再次授权；已有授予在新授权成功前仍留在密文缓存中。
    pub async fn connect(&self, connector_id: &str) -> Result<ConnectorAccountStatus, Error> {
        let provider = self.registry.require(connector_id)?;
        self.pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(connector_id);
        match provider.connect().await {
            Ok(connection) => match self.apply(connector_id, connection) {
                Ok(status) => Ok(status),
                // 与 Java 一致：落库失败折叠为 CONNECT_FAILED 状态，而不是把 500 抛给桌面。
                Err(_) => Ok(self.failure(
                    connector_id,
                    "CONNECT_FAILED",
                    cache_write_failure(),
                    ConnectorAccountState::Error,
                )),
            },
            Err(error) => Ok(self.failure(
                connector_id,
                "CONNECT_FAILED",
                error,
                ConnectorAccountState::Error,
            )),
        }
    }

    /// 校验一次性 state 后完成 OAuth；回调只接收授权码，不接收前端提交的令牌。
    pub async fn complete_authorization(
        &self,
        connector_id: &str,
        code: &str,
        state: &str,
    ) -> Result<ConnectorAccountStatus, Error> {
        let provider = self.registry.require(connector_id)?;
        if code.trim().is_empty() {
            return Ok(self.error(
                connector_id,
                "AUTHORIZATION_CODE_REQUIRED",
                "缺少 OAuth 授权码",
                false,
            ));
        }
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(connector_id);
        let Some(pending) = pending else {
            return Ok(self.error(
                connector_id,
                "AUTHORIZATION_NOT_STARTED",
                "请先发起连接或再次授权",
                false,
            ));
        };
        if SystemTime::now() >= pending.expires_at {
            return Ok(self.error(
                connector_id,
                "AUTHORIZATION_EXPIRED",
                "OAuth 授权已过期，请重新发起",
                true,
            ));
        }
        if !constant_time_eq(pending.state.as_bytes(), state.as_bytes()) {
            return Ok(self.error(
                connector_id,
                "AUTHORIZATION_STATE_MISMATCH",
                "OAuth state 校验失败，请重新授权",
                false,
            ));
        }
        match provider.complete_authorization(code, state).await {
            Ok(connection) => match self.apply(connector_id, connection) {
                Ok(status) => Ok(status),
                Err(_) => Ok(self.failure(
                    connector_id,
                    "AUTHORIZATION_FAILED",
                    cache_write_failure(),
                    ConnectorAccountState::Error,
                )),
            },
            Err(error) => Ok(self.failure(
                connector_id,
                "AUTHORIZATION_FAILED",
                error,
                ConnectorAccountState::Error,
            )),
        }
    }

    /// 读取状态并被动刷新已过期授予（HTTP 端点与列表使用）。
    pub async fn status_async(&self, connector_id: &str) -> Result<ConnectorAccountStatus, Error> {
        self.registry.require(connector_id)?;
        let current = self
            .registry
            .find_status(connector_id)
            .unwrap_or_else(|| self.disconnected(connector_id, None));
        let grant = match self.token_cache.find(connector_id) {
            Ok(grant) => grant,
            Err(error) => {
                return Ok(self.failure(
                    connector_id,
                    "TOKEN_CACHE_UNAVAILABLE",
                    cache_failure(&error),
                    ConnectorAccountState::Error,
                ));
            }
        };
        let revoked = matches!(
            current.state,
            ConnectorAccountState::Connected | ConnectorAccountState::Expired
        );
        if revoked && grant.is_none() {
            return Ok(self.error(
                connector_id,
                "TOKEN_NOT_FOUND",
                "服务端令牌不可用，请重新连接",
                false,
            ));
        }
        if let Some(grant) = grant {
            let expired = grant.is_expired(SystemTime::now());
            let needs_refresh = match current.state {
                ConnectorAccountState::Connected => expired,
                ConnectorAccountState::Expired => true,
                _ => false,
            };
            if needs_refresh {
                return self.refresh(connector_id).await;
            }
        }
        Ok(current)
    }

    /// 全部已注册 Provider 的状态（按 connectorId 升序）。
    pub async fn list_status(&self) -> Vec<ConnectorAccountStatus> {
        let mut statuses = Vec::new();
        for connector_id in self.registry.connector_ids() {
            match self.status_async(&connector_id).await {
                Ok(status) => statuses.push(status),
                Err(_) => continue,
            }
        }
        statuses
    }

    /// 显式刷新；不支持刷新的端口返回可诊断状态而不是原始第三方错误。
    pub async fn refresh(&self, connector_id: &str) -> Result<ConnectorAccountStatus, Error> {
        let provider = self.registry.require(connector_id)?;
        let current = match self.token_cache.find(connector_id) {
            Ok(grant) => grant,
            Err(error) => {
                return Ok(self.failure(
                    connector_id,
                    "TOKEN_CACHE_UNAVAILABLE",
                    cache_failure(&error),
                    ConnectorAccountState::Error,
                ));
            }
        };
        let Some(grant) = current else {
            return Ok(self.error(connector_id, "NOT_CONNECTED", "连接器尚未连接", false));
        };
        let expired = grant.is_expired(SystemTime::now());
        match provider.refresh(&grant).await {
            Ok(connection) => match self.apply(connector_id, connection) {
                Ok(status) => Ok(status),
                Err(_) => Ok(self.failure(
                    connector_id,
                    "REFRESH_FAILED",
                    cache_write_failure(),
                    if expired {
                        ConnectorAccountState::Expired
                    } else {
                        ConnectorAccountState::Error
                    },
                )),
            },
            Err(error) => Ok(self.failure(
                connector_id,
                "REFRESH_FAILED",
                error,
                if expired {
                    ConnectorAccountState::Expired
                } else {
                    ConnectorAccountState::Error
                },
            )),
        }
    }

    /// 本地登出优先：即使远端吊销失败也清理密文授予与待授权状态。
    pub async fn disconnect(&self, connector_id: &str) -> Result<ConnectorAccountStatus, Error> {
        let provider = self.registry.require(connector_id)?;
        let mut problem: Option<ConnectorAccountError> = None;
        match self.token_cache.find(connector_id) {
            Ok(Some(grant)) => {
                if let Err(error) = provider.disconnect(&grant).await {
                    problem = Some(error);
                }
            }
            Ok(None) => {}
            Err(error) => {
                problem = Some(cache_failure(&error));
            }
        }
        if let Err(error) = self.token_cache.remove(connector_id) {
            if problem.is_none() {
                problem = Some(cache_failure(&error));
            }
        }
        self.pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(connector_id);
        let diagnostic = problem
            .map(|error| ConnectorDiagnostic::new("DISCONNECT_FAILED", error.message, false));
        Ok(self.disconnected(connector_id, diagnostic))
    }

    /// 落库并返回快照。
    fn apply(
        &self,
        connector_id: &str,
        connection: ConnectorConnection,
    ) -> Result<ConnectorAccountStatus, Error> {
        match connection {
            ConnectorConnection::Authorized(grant) => {
                let expires_at = grant.expires_at();
                self.token_cache.save(connector_id, grant)?;
                self.pending
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .remove(connector_id);
                let status = ConnectorAccountStatus::new(
                    connector_id,
                    ConnectorAccountState::Connected,
                    None,
                    ConnectorAccountStatus::expires_at_field(expires_at),
                    None,
                );
                self.registry.save_status(&status);
                Ok(status)
            }
            ConnectorConnection::AuthorizationRequired {
                authorization_url,
                authorization_state,
            } => {
                self.pending
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .insert(
                        connector_id.to_owned(),
                        PendingAuthorization {
                            state: authorization_state,
                            expires_at: SystemTime::now() + AUTHORIZATION_TTL,
                        },
                    );
                let status = ConnectorAccountStatus::new(
                    connector_id,
                    ConnectorAccountState::AuthorizationRequired,
                    Some(authorization_url),
                    None,
                    None,
                );
                self.registry.save_status(&status);
                Ok(status)
            }
        }
    }

    fn disconnected(
        &self,
        connector_id: &str,
        diagnostic: Option<ConnectorDiagnostic>,
    ) -> ConnectorAccountStatus {
        let status = ConnectorAccountStatus::new(
            connector_id,
            ConnectorAccountState::Disconnected,
            None,
            None,
            diagnostic,
        );
        self.registry.save_status(&status);
        status
    }

    fn error(
        &self,
        connector_id: &str,
        code: &str,
        message: &str,
        retryable: bool,
    ) -> ConnectorAccountStatus {
        let status = ConnectorAccountStatus::failed(
            connector_id,
            ConnectorAccountState::Error,
            ConnectorDiagnostic::new(code, message, retryable),
        );
        self.registry.save_status(&status);
        status
    }

    fn failure(
        &self,
        connector_id: &str,
        fallback_code: &str,
        error: ConnectorAccountError,
        state: ConnectorAccountState,
    ) -> ConnectorAccountStatus {
        let diagnostic = ConnectorDiagnostic::new(
            if error.code.is_empty() {
                fallback_code
            } else {
                &error.code
            },
            error.message,
            error.retryable,
        );
        let status = ConnectorAccountStatus::failed(connector_id, state, diagnostic);
        self.registry.save_status(&status);
        status
    }
}

/// 令牌缓存读取失败：与 Java 一致归类为可重试的 `TOKEN_CACHE_UNAVAILABLE`。
fn cache_failure(error: &Error) -> ConnectorAccountError {
    ConnectorAccountError::new(
        "TOKEN_CACHE_UNAVAILABLE",
        format!("连接器操作失败（{}）", error.message()),
        true,
    )
}

/// 令牌缓存写入失败：作为操作失败的兜底诊断（调用方决定 fallback code）。
fn cache_write_failure() -> ConnectorAccountError {
    ConnectorAccountError::new("", "连接器操作失败（令牌缓存不可用）", true)
}

/// 固定时间比较，避免按字节提前返回泄露 state 前缀。
fn constant_time_eq(expected: &[u8], actual: &[u8]) -> bool {
    if expected.len() != actual.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected.iter().zip(actual.iter()) {
        diff |= left ^ right;
    }
    diff == 0
}
