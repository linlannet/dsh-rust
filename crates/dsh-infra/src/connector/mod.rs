//! 渠道连接器账号适配器：飞书 / 企业微信 / 钉钉（服务端取号）与 Notion / Linear（OAuth2）。
//!
//! 与 dsh-java 0.2.3 `plugins/dsh-connector-providers` 对齐：令牌只在服务端
//! 交换并写入 [`AesGcmTokenCache`]，凭据来源为环境变量，任何错误消息都不包含密钥。

pub mod cache;
pub mod dingtalk;
pub mod feishu;
pub mod linear;
pub mod notion;
pub mod oauth;
pub mod wecom;

use std::sync::Arc;
use std::time::Duration;

use dsh_domain::{ConnectorAccountError, ConnectorAccountRegistry, ConnectorTokenCache};

pub use cache::AesGcmTokenCache;
pub use dingtalk::{DingTalkProvider, DingTalkSettings};
pub use feishu::{FeishuProvider, FeishuSettings};
pub use linear::{LinearProvider, LinearSettings};
pub use notion::{NotionProvider, NotionSettings};
pub use wecom::{WeComProvider, WeComSettings};

/// 全部连接器配置；`token_key` 为令牌缓存密钥（Base64 256 位），缺省生成随机密钥。
#[derive(Debug, Clone, Default)]
pub struct ConnectorSettings {
    /// `DSH_CONNECTOR_TOKEN_KEY`。
    pub token_key: Option<String>,
    /// 飞书。
    pub feishu: FeishuSettings,
    /// 企业微信。
    pub wecom: WeComSettings,
    /// 钉钉。
    pub dingtalk: DingTalkSettings,
    /// Notion。
    pub notion: NotionSettings,
    /// Linear。
    pub linear: LinearSettings,
}

/// 装配注册表与令牌缓存。
///
/// 飞书/企业微信/钉钉**始终注册**（缺凭据时连接返回 `*_CREDENTIALS_REQUIRED` 诊断），
/// Notion/Linear 仅在配置了 clientId/clientSecret 时注册，与 dsh-java 行为一致。
pub fn build_connector_accounts(
    settings: &ConnectorSettings,
) -> Result<(Arc<ConnectorAccountRegistry>, Arc<dyn ConnectorTokenCache>), String> {
    let token_cache: Arc<dyn ConnectorTokenCache> =
        Arc::new(AesGcmTokenCache::from_key(settings.token_key.as_deref())?);
    let registry = ConnectorAccountRegistry::new();
    register(
        &registry,
        Arc::new(FeishuProvider::new(settings.feishu.clone())),
    )?;
    register(
        &registry,
        Arc::new(WeComProvider::new(settings.wecom.clone())),
    )?;
    register(
        &registry,
        Arc::new(DingTalkProvider::new(settings.dingtalk.clone())),
    )?;
    if settings.notion.has_credentials() {
        register(
            &registry,
            Arc::new(NotionProvider::new(settings.notion.clone())),
        )?;
    }
    if settings.linear.has_credentials() {
        register(
            &registry,
            Arc::new(LinearProvider::new(settings.linear.clone())),
        )?;
    }
    Ok((Arc::new(registry), token_cache))
}

fn register(
    registry: &ConnectorAccountRegistry,
    provider: Arc<dyn dsh_domain::ConnectorAccountPort>,
) -> Result<(), String> {
    registry
        .register(provider)
        .map_err(|error| error.message().to_owned())
}

/// 带超时的 HTTP 客户端（连接 5s、整体 10s，与 dsh-java 的 JDK HttpClient 参数一致）。
pub(crate) fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_default()
}

/// 空/空白视为未配置。
pub(crate) fn is_blank(value: Option<&str>) -> bool {
    value.map(|text| text.trim().is_empty()).unwrap_or(true)
}

/// 5xx 与 429 视为可重试，其余 4xx 是厂商明确拒绝。
pub(crate) fn retryable_status(status: u16) -> bool {
    status >= 500 || status == 429
}

/// 折叠第三方响应体：只保留前缀，避免把原始报文透传给桌面。
pub(crate) fn preview(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let preview: String = trimmed.chars().take(200).collect();
    format!(" {preview}")
}

/// OAuth2 表单换令牌（Notion / Linear 共用）。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn request_form_token(
    client: &reqwest::Client,
    endpoint: &str,
    form: String,
    basic: Option<(&str, &str)>,
    vendor: &str,
    rejected_code: &str,
    failed_code: &str,
) -> Result<dsh_domain::ConnectorTokenGrant, ConnectorAccountError> {
    let mut request = client
        .post(endpoint)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(form);
    if let Some((client_id, client_secret)) = basic {
        request = request.header(
            reqwest::header::AUTHORIZATION,
            oauth::basic_auth(client_id, client_secret),
        );
    }
    let response = request.send().await.map_err(|error| {
        ConnectorAccountError::new(failed_code, format!("{vendor}令牌请求失败: {error}"), true)
    })?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(ConnectorAccountError::new(
            rejected_code,
            format!(
                "{vendor}拒绝颁发令牌: HTTP {}{}",
                status.as_u16(),
                preview(&body)
            ),
            retryable_status(status.as_u16()),
        ));
    }
    parse_oauth_token(&body, vendor, rejected_code, failed_code)
}

/// 解析 OAuth2 令牌响应（`access_token` / `refresh_token` / `expires_in`）。
///
/// 与 Java 一致：响应无法解析按「取号失败（可重试）」处理，缺少 `access_token`
/// 按「厂商拒绝（不可重试）」处理。
pub(crate) fn parse_oauth_token(
    body: &str,
    vendor: &str,
    rejected_code: &str,
    failed_code: &str,
) -> Result<dsh_domain::ConnectorTokenGrant, ConnectorAccountError> {
    let root: serde_json::Value = serde_json::from_str(body).map_err(|error| {
        ConnectorAccountError::new(failed_code, format!("换取{vendor}令牌失败: {error}"), true)
    })?;
    let access_token = root
        .get("access_token")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            ConnectorAccountError::new(
                rejected_code,
                format!("{vendor}令牌响应缺少 access_token"),
                false,
            )
        })?;
    let refresh_token = root
        .get("refresh_token")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned);
    let expires_in = root
        .get("expires_in")
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    Ok(dsh_domain::ConnectorTokenGrant::new(
        access_token,
        refresh_token,
        expires_in,
    ))
}
