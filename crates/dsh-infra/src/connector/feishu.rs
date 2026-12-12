//! 飞书（Lark）：以 `app_id + app_secret` 换取 `tenant_access_token`。
//!
//! 非交互式 client_credentials 流程，无需浏览器 OAuth；到期后用应用凭据重新换取。

use dsh_domain::{
    BoxFuture, ConnectorAccountError, ConnectorAccountPort, ConnectorConnection,
    ConnectorTokenGrant,
};

use super::{http_client, is_blank};

/// 连接器标识。
pub const CONNECTOR_ID: &str = "feishu";
/// 默认取号端点。
pub const DEFAULT_TOKEN_ENDPOINT: &str =
    "https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal";

/// 飞书配置。
#[derive(Debug, Clone)]
pub struct FeishuSettings {
    /// `DSH_FEISHU_APP_ID`。
    pub app_id: Option<String>,
    /// `DSH_FEISHU_APP_SECRET`。
    pub app_secret: Option<String>,
    /// `DSH_FEISHU_TOKEN_ENDPOINT`。
    pub token_endpoint: String,
}

impl Default for FeishuSettings {
    fn default() -> Self {
        Self {
            app_id: None,
            app_secret: None,
            token_endpoint: DEFAULT_TOKEN_ENDPOINT.to_owned(),
        }
    }
}

impl FeishuSettings {
    /// 是否已配置应用凭据。
    pub fn has_credentials(&self) -> bool {
        !is_blank(self.app_id.as_deref()) && !is_blank(self.app_secret.as_deref())
    }
}

/// 飞书账号提供方。
pub struct FeishuProvider {
    settings: FeishuSettings,
    client: reqwest::Client,
}

impl FeishuProvider {
    /// 使用默认 HTTP 客户端构造。
    pub fn new(settings: FeishuSettings) -> Self {
        Self {
            settings,
            client: http_client(),
        }
    }

    /// 注入自定义 HTTP 客户端（测试用）。
    pub fn with_client(settings: FeishuSettings, client: reqwest::Client) -> Self {
        Self { settings, client }
    }

    async fn fetch_token(&self) -> Result<ConnectorTokenGrant, ConnectorAccountError> {
        let (Some(app_id), Some(app_secret)) = (
            self.settings.app_id.as_deref(),
            self.settings.app_secret.as_deref(),
        ) else {
            return Err(ConnectorAccountError::new(
                "FEISHU_CREDENTIALS_REQUIRED",
                "飞书 appId/appSecret 未配置，无法连接",
                false,
            ));
        };
        let response = self
            .client
            .post(&self.settings.token_endpoint)
            .json(&serde_json::json!({ "app_id": app_id, "app_secret": app_secret }))
            .send()
            .await
            .map_err(|error| {
                ConnectorAccountError::new(
                    "FEISHU_TOKEN_FETCH_FAILED",
                    format!("获取飞书 tenant_access_token 失败: {error}"),
                    true,
                )
            })?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(ConnectorAccountError::new(
                "FEISHU_TOKEN_FETCH_FAILED",
                format!("飞书令牌接口返回 HTTP {}", status.as_u16()),
                true,
            ));
        }
        let root: serde_json::Value = serde_json::from_str(&body).map_err(|error| {
            // 与 Java 一致：响应无法解析属于取号失败（可重试），不是厂商拒绝。
            ConnectorAccountError::new(
                "FEISHU_TOKEN_FETCH_FAILED",
                format!("获取飞书 tenant_access_token 失败: {error}"),
                true,
            )
        })?;
        let code = root
            .get("code")
            .and_then(|value| value.as_i64())
            .unwrap_or(-1);
        if code != 0 {
            // 厂商已明确拒绝（凭据/应用非法），重试不会改变结果。
            return Err(ConnectorAccountError::new(
                "FEISHU_TOKEN_REJECTED",
                format!(
                    "飞书拒绝颁发令牌: code={code} msg={}",
                    root.get("msg")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                ),
                false,
            ));
        }
        let token = root
            .get("tenant_access_token")
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                ConnectorAccountError::new(
                    "FEISHU_TOKEN_REJECTED",
                    "飞书令牌响应缺少 tenant_access_token",
                    false,
                )
            })?;
        let expire = root
            .get("expire")
            .and_then(|value| value.as_i64())
            .unwrap_or(0);
        Ok(ConnectorTokenGrant::new(token, None, expire))
    }
}

impl ConnectorAccountPort for FeishuProvider {
    fn connector_id(&self) -> &str {
        CONNECTOR_ID
    }

    fn connect(&self) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        Box::pin(async move {
            let grant = self.fetch_token().await?;
            Ok(ConnectorConnection::Authorized(grant))
        })
    }

    /// 飞书 `tenant_access_token` 无 refresh_token；到期用应用凭据重新换取。
    fn refresh(
        &self,
        _current: &ConnectorTokenGrant,
    ) -> BoxFuture<'_, Result<ConnectorConnection, ConnectorAccountError>> {
        self.connect()
    }
}
