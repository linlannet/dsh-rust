//! 连接器账号对外可见的值对象。
//!
//! 契约字段以 `contracts/v1/http/desktop/connector-*.schema.json` 为准：
//! 状态快照**不含** accessToken / refreshToken / 授权码，令牌只存在于领域层
//! 的 `ConnectorTokenGrant` 与基础设施的密文缓存中。

use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::time::{format_rfc3339, now_rfc3339};

/// 连接器账号状态，字符串取值与桌面 `ConnectorAccountState` 一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConnectorAccountState {
    /// 未连接（初始或登出后）。
    Disconnected,
    /// 等待用户在浏览器完成 OAuth 授权。
    AuthorizationRequired,
    /// 已连接且服务端持有有效令牌。
    Connected,
    /// 令牌已过期且刷新失败或不可刷新。
    Expired,
    /// 操作失败，诊断见 `diagnostic`。
    Error,
}

impl ConnectorAccountState {
    /// 契约字符串。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Disconnected => "DISCONNECTED",
            Self::AuthorizationRequired => "AUTHORIZATION_REQUIRED",
            Self::Connected => "CONNECTED",
            Self::Expired => "EXPIRED",
            Self::Error => "ERROR",
        }
    }
}

/// 分类诊断；`message` 必须可安全展示，不得携带令牌、授权码或第三方原始响应体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorDiagnostic {
    /// 稳定诊断码，如 `FEISHU_CREDENTIALS_REQUIRED`。
    pub code: String,
    /// 用户可读原因。
    pub message: String,
    /// 是否可通过重试恢复。
    pub retryable: bool,
}

impl ConnectorDiagnostic {
    /// 构造诊断。
    pub fn new(code: impl Into<String>, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable,
        }
    }
}

/// 账号状态快照（桌面 `ConnectorAccountStatus`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorAccountStatus {
    /// 连接器标识。
    pub connector_id: String,
    /// 当前状态。
    pub state: ConnectorAccountState,
    /// 是否已连接（`state == CONNECTED` 的冗余字段，供前端直接判断）。
    pub connected: bool,
    /// 待用户完成的授权地址；仅在 `AUTHORIZATION_REQUIRED` 时有值。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authorization_url: Option<String>,
    /// 令牌到期时间（RFC3339）；无到期时间或未连接时为空。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// 快照更新时间（RFC3339）。
    pub updated_at: String,
    /// 失败诊断。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<ConnectorDiagnostic>,
}

impl ConnectorAccountStatus {
    /// 以当前时间生成快照。
    pub fn new(
        connector_id: impl Into<String>,
        state: ConnectorAccountState,
        authorization_url: Option<String>,
        expires_at: Option<String>,
        diagnostic: Option<ConnectorDiagnostic>,
    ) -> Self {
        Self {
            connector_id: connector_id.into(),
            state,
            connected: state == ConnectorAccountState::Connected,
            authorization_url,
            expires_at,
            updated_at: now_rfc3339(),
            diagnostic,
        }
    }

    /// 带诊断的失败快照。
    pub fn failed(
        connector_id: impl Into<String>,
        state: ConnectorAccountState,
        diagnostic: ConnectorDiagnostic,
    ) -> Self {
        Self::new(connector_id, state, None, None, Some(diagnostic))
    }

    /// 把到期时间格式化为契约字段。
    pub fn expires_at_field(expires_at: Option<SystemTime>) -> Option<String> {
        expires_at.map(format_rfc3339)
    }
}

/// 连接器评估条目（桌面 `ConnectorAssessment`）：品牌、多语言名称与功能预览。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorAssessment {
    /// 连接器标识。
    pub connector_id: String,
    /// 英文展示名。
    pub display_name: String,
    /// 上游接入形态（如 `lark-cli + 技能`、`共享 MCP 管理器`）。
    pub upstream_form: String,
    /// 本仓采用的接入策略说明；字段名沿用桌面契约的 `javaStrategy`。
    pub java_strategy: String,
    /// 决策：`接入` / `替代实现` / `不接入`。
    pub decision: String,
    /// 替代方案说明。
    pub alternative: String,
    /// 品牌图标标识。
    pub brand_icon: String,
    /// 多语言名称（必须包含 `zh-CN` 与 `en-US`）。
    pub localized_names: std::collections::BTreeMap<String, String>,
    /// 多语言功能预览。
    pub feature_previews: std::collections::BTreeMap<String, Vec<String>>,
}
