//! Linear：OAuth2 授权码流程。
//!
//! `connect()` 返回授权地址；回调由 `complete_authorization(code, state)` 换取令牌。
//! Linear 不提供 refresh_token，到期需重新授权；远端无吊销端点，`disconnect` 仅清理本地缓存。

use dsh_domain::{
    BoxFuture, ConnectorAccountError, ConnectorAccountPort, ConnectorConnection,
    ConnectorTokenGrant,
};

use super::oauth::{authorize_url, form_body, percent_encode, secure_state};
use super::{http_client, is_blank, request_form_token};

/// 连接器标识。
pub const CONNECTOR_ID: &str = "linear";
/// 默认授权端点。
pub const DEFAULT_AUTHORIZE_ENDPOINT: &str = "https://linear.app/oauth/authorize";
/// 默认令牌端点。
pub const DEFAULT_TOKEN_ENDPOINT: &str = "https://api.linear.app/oauth/token";
/// 默认 scope。
pub const DEFAULT_SCOPE: &str = "read";
/// 默认回调地址（Rust sidecar 默认端口 8090）。
pub const DEFAULT_REDIRECT_URI: &str =
    "http://localhost:8090/api/harness/connectors/accounts/linear/oauth/callback";

/// Linear 配置。
#[derive(Debug, Clone)]
pub struct LinearSettings {
    /// `DSH_LINEAR_CLIENT_ID`。
    pub client_id: Option<String>,
    /// `DSH_LINEAR_CLIENT_SECRET`。
    pub client_secret: Option<String>,
    /// `DSH_LINEAR_REDIRECT_URI`。
    pub redirect_uri: String,
    /// `DSH_LINEAR_AUTHORIZE_ENDPOINT`。
    pub authorize_endpoint: String,
    /// `DSH_LINEAR_TOKEN_ENDPOINT`。
    pub token_endpoint: String,
    /// `DSH_LINEAR_SCOPE`。
    pub scope: String,
}

impl Default for LinearSettings {
    fn default() -> Self {
        Self {
            client_id: None,
            client_secret: None,
            redirect_uri: DEFAULT_REDIRECT_URI.to_owned(),
            authorize_endpoint: DEFAULT_AUTHORIZE_ENDPOINT.to_owned(),
            token_endpoint: DEFAULT_TOKEN_ENDPOINT.to_owned(),
            scope: DEFAULT_SCOPE.to_owned(),
        }
    }
}

impl LinearSettings {
    /// 是否已配置 OAuth 客户端凭据。
    pub fn has_credentials(&self) -> bool {
        !is_blank(self.client_id.as_deref()) && !is_blank(self.client_secret.as_deref())
    }
}

/// Linear 账号提供方。
pub struct LinearProvider {
    settings: LinearSettings,
    client: reqwest::Client,
}

impl LinearProvider {
    /// 使用默认 HTTP 客户端构造。
    pub fn new(settings: LinearSettings) -> Self {
        Self {
            settings,
            client: http_client(),
        }
    }

    /// 注入自定义 HTTP 客户端（测试用）。
    pub fn with_client(settings: LinearSettings, client: reqwest::Client) -> Self {
        Self { settings, client }
    }

    fn require_credentials(&self) -> Result<(&str, &str), ConnectorAccountError> {
        match (
            self.settings.client_id.as_deref(),
            self.settings.client_secret.as_deref(),
        ) {
            (Some(client_id), Some(client_secret))
                if !is_blank(Some(client_id)) && !is_blank(Some(client_secret)) =>
            {
                Ok((client_id, client_secret))
            }
            _ => Err(ConnectorAccountError::new(
                "LINEAR_CREDENTIALS_REQUIRED",
                "Linear clientId/clientSecret 未配置，无法连接",
                false,
            )),
        }
    }
}

impl ConnectorAccountPort for LinearProvider {
    fn connector_id(&self) -> &str {
        CONNECTOR_ID
    }

    fn connect(&self) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        Box::pin(async move {
            let (client_id, _) = self.require_credentials()?;
            let state = secure_state();
            let scope = format!("scope={}", percent_encode(&self.settings.scope));
            let url = authorize_url(
                &self.settings.authorize_endpoint,
                client_id,
                &self.settings.redirect_uri,
                &state,
                Some(&scope),
            );
            Ok(ConnectorConnection::AuthorizationRequired {
                authorization_url: url,
                authorization_state: state,
            })
        })
    }

    fn complete_authorization(
        &self,
        code: &str,
        _state: &str,
    ) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        let code = code.to_owned();
        Box::pin(async move {
            let (client_id, client_secret) = self.require_credentials()?;
            if is_blank(Some(&code)) {
                return Err(ConnectorAccountError::new(
                    "LINEAR_AUTHORIZATION_CODE_REQUIRED",
                    "Linear 授权码缺失",
                    false,
                ));
            }
            let form = form_body(&[
                ("client_id", client_id),
                ("client_secret", client_secret),
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &self.settings.redirect_uri),
            ]);
            let grant = request_form_token(
                &self.client,
                &self.settings.token_endpoint,
                form,
                None,
                "Linear",
                "LINEAR_TOKEN_REJECTED",
                "LINEAR_TOKEN_FETCH_FAILED",
            )
            .await?;
            Ok(ConnectorConnection::Authorized(grant))
        })
    }

    fn refresh(
        &self,
        current: &ConnectorTokenGrant,
    ) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        let refresh_token = current.refresh_token().map(str::to_owned);
        Box::pin(async move {
            let (client_id, client_secret) = self.require_credentials()?;
            let Some(refresh_token) = refresh_token else {
                return Err(ConnectorAccountError::new(
                    "REFRESH_UNSUPPORTED",
                    "Linear 未返回 refresh_token，请重新授权",
                    false,
                ));
            };
            let form = form_body(&[
                ("client_id", client_id),
                ("client_secret", client_secret),
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh_token),
            ]);
            let refreshed = request_form_token(
                &self.client,
                &self.settings.token_endpoint,
                form,
                None,
                "Linear",
                "LINEAR_TOKEN_REJECTED",
                "LINEAR_TOKEN_REFRESH_FAILED",
            )
            .await?;
            let grant = refreshed.with_fallback_refresh_token(Some(&refresh_token));
            Ok(ConnectorConnection::Authorized(grant))
        })
    }
}
