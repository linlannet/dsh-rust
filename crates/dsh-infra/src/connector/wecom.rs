//! 企业微信（WeCom）：以 `corpid + corpsecret` 换取 `access_token`。
//!
//! 非交互式服务端取号；`errcode == -1` 视为系统繁忙（可重试），其余非零为厂商拒绝。

use dsh_domain::{
    BoxFuture, ConnectorAccountError, ConnectorAccountPort, ConnectorConnection,
    ConnectorTokenGrant,
};

use super::oauth::percent_encode;
use super::{http_client, is_blank};

/// 连接器标识。
pub const CONNECTOR_ID: &str = "wecom";
/// 默认取号端点。
pub const DEFAULT_TOKEN_ENDPOINT: &str = "https://qyapi.weixin.qq.com/cgi-bin/gettoken";

/// 企业微信配置。
#[derive(Debug, Clone)]
pub struct WeComSettings {
    /// `DSH_WECOM_CORP_ID`。
    pub corp_id: Option<String>,
    /// `DSH_WECOM_CORP_SECRET`。
    pub corp_secret: Option<String>,
    /// `DSH_WECOM_TOKEN_ENDPOINT`。
    pub token_endpoint: String,
}

impl Default for WeComSettings {
    fn default() -> Self {
        Self {
            corp_id: None,
            corp_secret: None,
            token_endpoint: DEFAULT_TOKEN_ENDPOINT.to_owned(),
        }
    }
}

impl WeComSettings {
    /// 是否已配置企业凭据。
    pub fn has_credentials(&self) -> bool {
        !is_blank(self.corp_id.as_deref()) && !is_blank(self.corp_secret.as_deref())
    }
}

/// 企业微信账号提供方。
pub struct WeComProvider {
    settings: WeComSettings,
    client: reqwest::Client,
}

impl WeComProvider {
    /// 使用默认 HTTP 客户端构造。
    pub fn new(settings: WeComSettings) -> Self {
        Self {
            settings,
            client: http_client(),
        }
    }

    /// 注入自定义 HTTP 客户端（测试用）。
    pub fn with_client(settings: WeComSettings, client: reqwest::Client) -> Self {
        Self { settings, client }
    }

    fn endpoint(&self, corp_id: &str, corp_secret: &str) -> String {
        let separator = if self.settings.token_endpoint.contains('?') {
            '&'
        } else {
            '?'
        };
        format!(
            "{}{separator}corpid={}&corpsecret={}",
            self.settings.token_endpoint,
            percent_encode(corp_id),
            percent_encode(corp_secret)
        )
    }

    async fn fetch_token(&self) -> Result<ConnectorTokenGrant, ConnectorAccountError> {
        let (Some(corp_id), Some(corp_secret)) = (
            self.settings.corp_id.as_deref(),
            self.settings.corp_secret.as_deref(),
        ) else {
            return Err(ConnectorAccountError::new(
                "WECOM_CREDENTIALS_REQUIRED",
                "企业微信 corpid/corpsecret 未配置，无法连接",
                false,
            ));
        };
        let response = self
            .client
            .get(self.endpoint(corp_id, corp_secret))
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| {
                ConnectorAccountError::new(
                    "WECOM_TOKEN_FETCH_FAILED",
                    format!("获取企业微信 access_token 失败: {error}"),
                    true,
                )
            })?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(ConnectorAccountError::new(
                "WECOM_TOKEN_FETCH_FAILED",
                format!("企业微信令牌接口返回 HTTP {}", status.as_u16()),
                true,
            ));
        }
        let root: serde_json::Value = serde_json::from_str(&body).map_err(|error| {
            // 与 Java 一致：响应无法解析属于取号失败（可重试），不是厂商拒绝。
            ConnectorAccountError::new(
                "WECOM_TOKEN_FETCH_FAILED",
                format!("获取企业微信 access_token 失败: {error}"),
                true,
            )
        })?;
        let errcode = root
            .get("errcode")
            .and_then(|value| value.as_i64())
            .unwrap_or(-1);
        if errcode != 0 {
            return Err(ConnectorAccountError::new(
                "WECOM_TOKEN_REJECTED",
                format!(
                    "企业微信拒绝颁发令牌: errcode={errcode} errmsg={}",
                    root.get("errmsg")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                ),
                errcode == -1,
            ));
        }
        let token = root
            .get("access_token")
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                ConnectorAccountError::new(
                    "WECOM_TOKEN_REJECTED",
                    "企业微信令牌响应缺少 access_token",
                    false,
                )
            })?;
        let expires_in = root
            .get("expires_in")
            .and_then(|value| value.as_i64())
            .unwrap_or(0);
        Ok(ConnectorTokenGrant::new(token, None, expires_in))
    }
}

impl ConnectorAccountPort for WeComProvider {
    fn connector_id(&self) -> &str {
        CONNECTOR_ID
    }

    fn connect(&self) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        Box::pin(async move {
            let grant = self.fetch_token().await?;
            Ok(ConnectorConnection::Authorized(grant))
        })
    }

    /// 企业微信 `access_token` 无 refresh_token；到期用企业凭据重新换取。
    fn refresh(
        &self,
        _current: &ConnectorTokenGrant,
    ) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        self.connect()
    }
}
