//! Notion：OAuth2 授权码流程。
//!
//! `connect()` 返回授权地址；回调由 `complete_authorization(code, state)` 换取令牌。
//! Notion `access_token` 不携带 `expires_in`/`refresh_token`，到期需重新授权；
//! `disconnect` 尝试远端吊销，失败不影响本地缓存清理。

use dsh_domain::{
    BoxFuture, ConnectorAccountError, ConnectorAccountPort, ConnectorConnection,
    ConnectorTokenGrant,
};

use super::oauth::{authorize_url, percent_encode, secure_state};
use super::{http_client, is_blank, request_form_token};

/// 连接器标识。
pub const CONNECTOR_ID: &str = "notion";
/// 默认授权端点。
pub const DEFAULT_AUTHORIZE_ENDPOINT: &str = "https://api.notion.com/v1/oauth/authorize";
/// 默认令牌端点。
pub const DEFAULT_TOKEN_ENDPOINT: &str = "https://api.notion.com/v1/oauth/token";
/// 默认吊销端点。
pub const DEFAULT_REVOKE_ENDPOINT: &str = "https://api.notion.com/v1/oauth/tokens";
/// 默认回调地址（Rust sidecar 默认端口 8090）。
pub const DEFAULT_REDIRECT_URI: &str =
    "http://localhost:8090/api/harness/connectors/accounts/notion/oauth/callback";

/// Notion 配置。
#[derive(Debug, Clone)]
pub struct NotionSettings {
    /// `DSH_NOTION_CLIENT_ID`。
    pub client_id: Option<String>,
    /// `DSH_NOTION_CLIENT_SECRET`。
    pub client_secret: Option<String>,
    /// `DSH_NOTION_REDIRECT_URI`。
    pub redirect_uri: String,
    /// `DSH_NOTION_AUTHORIZE_ENDPOINT`。
    pub authorize_endpoint: String,
    /// `DSH_NOTION_TOKEN_ENDPOINT`。
    pub token_endpoint: String,
    /// `DSH_NOTION_REVOKE_ENDPOINT`。
    pub revoke_endpoint: String,
}

impl Default for NotionSettings {
    fn default() -> Self {
        Self {
            client_id: None,
            client_secret: None,
            redirect_uri: DEFAULT_REDIRECT_URI.to_owned(),
            authorize_endpoint: DEFAULT_AUTHORIZE_ENDPOINT.to_owned(),
            token_endpoint: DEFAULT_TOKEN_ENDPOINT.to_owned(),
            revoke_endpoint: DEFAULT_REVOKE_ENDPOINT.to_owned(),
        }
    }
}

impl NotionSettings {
    /// 是否已配置 OAuth 客户端凭据。
    pub fn has_credentials(&self) -> bool {
        !is_blank(self.client_id.as_deref()) && !is_blank(self.client_secret.as_deref())
    }
}

/// Notion 账号提供方。
pub struct NotionProvider {
    settings: NotionSettings,
    client: reqwest::Client,
}

impl NotionProvider {
    /// 使用默认 HTTP 客户端构造。
    pub fn new(settings: NotionSettings) -> Self {
        Self {
            settings,
            client: http_client(),
        }
    }

    /// 注入自定义 HTTP 客户端（测试用）。
    pub fn with_client(settings: NotionSettings, client: reqwest::Client) -> Self {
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
                "NOTION_CREDENTIALS_REQUIRED",
                "Notion clientId/clientSecret 未配置，无法连接",
                false,
            )),
        }
    }
}

impl ConnectorAccountPort for NotionProvider {
    fn connector_id(&self) -> &str {
        CONNECTOR_ID
    }

    fn connect(&self) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        Box::pin(async move {
            let (client_id, _) = self.require_credentials()?;
            let state = secure_state();
            let url = authorize_url(
                &self.settings.authorize_endpoint,
                client_id,
                &self.settings.redirect_uri,
                &state,
                Some("owner=user"),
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
                    "NOTION_AUTHORIZATION_CODE_REQUIRED",
                    "Notion 授权码缺失",
                    false,
                ));
            }
            let form = super::oauth::form_body(&[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &self.settings.redirect_uri),
            ]);
            let grant = request_form_token(
                &self.client,
                &self.settings.token_endpoint,
                form,
                Some((client_id, client_secret)),
                "Notion",
                "NOTION_TOKEN_REJECTED",
                "NOTION_TOKEN_FETCH_FAILED",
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
                    "Notion 未返回 refresh_token，请重新授权",
                    false,
                ));
            };
            let form = super::oauth::form_body(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh_token),
            ]);
            let refreshed = request_form_token(
                &self.client,
                &self.settings.token_endpoint,
                form,
                Some((client_id, client_secret)),
                "Notion",
                "NOTION_TOKEN_REJECTED",
                "NOTION_TOKEN_REFRESH_FAILED",
            )
            .await?;
            // 厂商未返回新 refresh_token 时沿用旧的。
            let grant = refreshed.with_fallback_refresh_token(Some(&refresh_token));
            Ok(ConnectorConnection::Authorized(grant))
        })
    }

    fn disconnect(
        &self,
        current: &ConnectorTokenGrant,
    ) -> BoxFuture<'_, Result<(), ConnectorAccountError>> {
        let access_token = current.access_token().to_owned();
        Box::pin(async move {
            if is_blank(Some(&self.settings.revoke_endpoint)) {
                return Ok(());
            }
            // 远端吊销失败不阻断登出：本地密文缓存无论如何都会清理。
            let endpoint = format!(
                "{}/{}",
                self.settings.revoke_endpoint.trim_end_matches('/'),
                percent_encode(&access_token)
            );
            let _ = self
                .client
                .delete(endpoint)
                .header(
                    reqwest::header::AUTHORIZATION,
                    format!("Bearer {access_token}"),
                )
                .send()
                .await;
            Ok(())
        })
    }
}
