//! 钉钉（DingTalk）：以 `appKey + appSecret` 换取 `accessToken`（新版 `/v1.0/oauth2/accessToken`）。
//!
//! 非交互式服务端取号；4xx 且正文带 `code` 视为厂商拒绝，仅 5xx/429 可重试。

use dsh_domain::{
    BoxFuture, ConnectorAccountError, ConnectorAccountPort, ConnectorConnection,
    ConnectorTokenGrant,
};

use super::{http_client, is_blank, retryable_status};

/// 连接器标识。
pub const CONNECTOR_ID: &str = "dingtalk";
/// 默认取号端点。
pub const DEFAULT_TOKEN_ENDPOINT: &str = "https://api.dingtalk.com/v1.0/oauth2/accessToken";

/// 钉钉配置。
#[derive(Debug, Clone)]
pub struct DingTalkSettings {
    /// `DSH_DINGTALK_APP_KEY`。
    pub app_key: Option<String>,
    /// `DSH_DINGTALK_APP_SECRET`。
    pub app_secret: Option<String>,
    /// `DSH_DINGTALK_TOKEN_ENDPOINT`。
    pub token_endpoint: String,
}

impl Default for DingTalkSettings {
    fn default() -> Self {
        Self {
            app_key: None,
            app_secret: None,
            token_endpoint: DEFAULT_TOKEN_ENDPOINT.to_owned(),
        }
    }
}

impl DingTalkSettings {
    /// 是否已配置应用凭据。
    pub fn has_credentials(&self) -> bool {
        !is_blank(self.app_key.as_deref()) && !is_blank(self.app_secret.as_deref())
    }
}

/// 钉钉账号提供方。
pub struct DingTalkProvider {
    settings: DingTalkSettings,
    client: reqwest::Client,
}

impl DingTalkProvider {
    /// 使用默认 HTTP 客户端构造。
    pub fn new(settings: DingTalkSettings) -> Self {
        Self {
            settings,
            client: http_client(),
        }
    }

    /// 注入自定义 HTTP 客户端（测试用）。
    pub fn with_client(settings: DingTalkSettings, client: reqwest::Client) -> Self {
        Self { settings, client }
    }

    async fn fetch_token(&self) -> Result<ConnectorTokenGrant, ConnectorAccountError> {
        let (Some(app_key), Some(app_secret)) = (
            self.settings.app_key.as_deref(),
            self.settings.app_secret.as_deref(),
        ) else {
            return Err(ConnectorAccountError::new(
                "DINGTALK_CREDENTIALS_REQUIRED",
                "钉钉 appKey/appSecret 未配置，无法连接",
                false,
            ));
        };
        let response = self
            .client
            .post(&self.settings.token_endpoint)
            .json(&serde_json::json!({ "appKey": app_key, "appSecret": app_secret }))
            .send()
            .await
            .map_err(|error| {
                ConnectorAccountError::new(
                    "DINGTALK_TOKEN_FETCH_FAILED",
                    format!("获取钉钉 accessToken 失败: {error}"),
                    true,
                )
            })?;
        let status = response.status();
        let retryable = retryable_status(status.as_u16());
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let detail: Option<serde_json::Value> = serde_json::from_str(&body).ok();
            let code = detail
                .as_ref()
                .and_then(|root| root.get("code"))
                .and_then(|value| value.as_str())
                .filter(|value| !value.trim().is_empty());
            return Err(match code {
                Some(code) => ConnectorAccountError::new(
                    "DINGTALK_TOKEN_REJECTED",
                    format!(
                        "钉钉拒绝颁发令牌: HTTP {} code={code} message={}",
                        status.as_u16(),
                        detail
                            .as_ref()
                            .and_then(|root| root.get("message"))
                            .and_then(|value| value.as_str())
                            .unwrap_or("")
                    ),
                    retryable,
                ),
                None => ConnectorAccountError::new(
                    "DINGTALK_TOKEN_FETCH_FAILED",
                    format!("钉钉令牌接口返回 HTTP {}", status.as_u16()),
                    retryable,
                ),
            });
        }
        let root: serde_json::Value = serde_json::from_str(&body).map_err(|error| {
            // 与 Java 一致：响应无法解析属于取号失败（可重试），不是厂商拒绝。
            ConnectorAccountError::new(
                "DINGTALK_TOKEN_FETCH_FAILED",
                format!("获取钉钉 accessToken 失败: {error}"),
                true,
            )
        })?;
        let token = root
            .get("accessToken")
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                ConnectorAccountError::new(
                    "DINGTALK_TOKEN_REJECTED",
                    format!(
                        "钉钉令牌响应缺少 accessToken: {}",
                        root.get("message")
                            .and_then(|value| value.as_str())
                            .unwrap_or("")
                    ),
                    false,
                )
            })?;
        let expire_in = root
            .get("expireIn")
            .and_then(|value| value.as_i64())
            .unwrap_or(0);
        Ok(ConnectorTokenGrant::new(token, None, expire_in))
    }
}

impl ConnectorAccountPort for DingTalkProvider {
    fn connector_id(&self) -> &str {
        CONNECTOR_ID
    }

    fn connect(&self) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        Box::pin(async move {
            let grant = self.fetch_token().await?;
            Ok(ConnectorConnection::Authorized(grant))
        })
    }

    /// 钉钉 `accessToken` 无 refresh_token；到期用应用凭据重新换取。
    fn refresh(
        &self,
        _current: &ConnectorTokenGrant,
    ) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        self.connect()
    }
}
