//! HTTP 与 SSE 接入层。

pub mod audit;
pub mod auth;
pub mod compat;
pub mod cors;
pub mod dto;
pub mod error;
pub mod router;
pub mod sse;
pub mod trace;

/// 对外路由常量。
pub mod routes {
    /// 健康检查（免鉴权）。
    pub const HEALTH: &str = "/health";
    /// 阻塞式 Agent 消息。
    pub const AGENT_MESSAGE: &str = "/api/agent/message";
    /// SSE 流式 Agent 消息。
    pub const AGENT_STREAM: &str = "/api/agent/stream";
    /// 取消运行。
    pub const AGENT_CANCEL: &str = "/api/agent/cancel";
    /// 会话事件回放。
    pub const SESSIONS_EVENTS: &str = "/api/sessions/{session_id}/events";
    /// 会话事件导出（JSONL / 文本）。
    pub const SESSION_EXPORT: &str = "/api/sessions/{session_id}/export";
    /// 只读审计视图（会话分页）。
    pub const AUDIT_SESSIONS: &str = "/api/audit/sessions";
    /// 桌面端：有效配置（readHealth 轮询目标）。
    pub const CONFIG_EFFECTIVE: &str = "/api/harness/config/effective";
    /// 桌面端：会话列表。
    pub const DESKTOP_SESSIONS: &str = "/api/harness/console/sessions";
    /// 桌面端：会话历史消息。
    pub const DESKTOP_MESSAGES: &str = "/api/harness/console/sessions/{session_id}/messages";
    /// 桌面端：按 agentId 取消当前运行。
    pub const AGENT_CANCEL_BY_ID: &str = "/api/agent/{agent_id}/cancel";
    /// 桌面端：工作区列表/创建。
    pub const WORKSPACES: &str = "/api/agent/workspaces";
    /// 桌面端：工作区重命名/删除。
    pub const WORKSPACE_ITEM: &str = "/api/agent/workspaces/{name}";
    /// 桌面端：模型设置列表/保存。
    pub const SETTINGS_MODELS: &str = "/api/harness/settings/models";
    /// 桌面端：切换生效模型。
    pub const SETTINGS_MODELS_ACTIVE: &str = "/api/harness/settings/models/active";
    /// 桌面端：探测上游模型。
    pub const SETTINGS_MODELS_DISCOVER: &str = "/api/harness/settings/models/discover";
    /// 桌面端：删除模型渠道。
    pub const SETTINGS_MODEL_ITEM: &str = "/api/harness/settings/models/{channel_code}";
    /// 桌面端：运行时可用模型。
    pub const RUNTIME_MODELS: &str = "/api/harness/runtime/models";
    /// 桌面端：渠道预设（本版空态）。
    pub const CHANNELS_PRESETS: &str = "/api/harness/channels/presets";
    /// 桌面端：连接器评估目录。
    pub const CONNECTOR_ASSESSMENTS: &str = "/api/harness/connectors/assessments";
    /// 桌面端：连接器账号状态列表。
    pub const CONNECTOR_ACCOUNTS: &str = "/api/harness/connectors/accounts";
    /// 桌面端：单连接器账号状态。
    pub const CONNECTOR_ACCOUNT: &str = "/api/harness/connectors/accounts/{connector_id}";
    /// 桌面端：发起连接或再次授权。
    pub const CONNECTOR_CONNECT: &str = "/api/harness/connectors/accounts/{connector_id}/connect";
    /// 桌面端：OAuth 回调（免鉴权，一次性 code/state）。
    pub const CONNECTOR_OAUTH_CALLBACK: &str =
        "/api/harness/connectors/accounts/{connector_id}/oauth/callback";
    /// 桌面端：断开连接并清理本地令牌缓存。
    pub const CONNECTOR_DISCONNECT: &str =
        "/api/harness/connectors/accounts/{connector_id}/disconnect";
    /// 桌面端：显式刷新令牌。
    pub const CONNECTOR_REFRESH: &str = "/api/harness/connectors/accounts/{connector_id}/refresh";
    /// 桌面端：待审批列表。
    pub const APPROVALS_PENDING: &str = "/api/harness/approvals/runtime/pending";
    /// 桌面端：审批决策（桌面实际调用路径）。
    pub const APPROVAL_RESOLVE: &str = "/api/harness/approvals/runtime/{approval_id}/resolve";
    /// 桌面端：批准审批单（设计文档路径）。
    pub const APPROVAL_APPROVE: &str = "/api/harness/approvals/{approval_id}/approve";
    /// 桌面端：拒绝审批单（设计文档路径）。
    pub const APPROVAL_REJECT: &str = "/api/harness/approvals/{approval_id}/reject";
    /// 桌面端：工具策略读取/替换（需管理 token 或回环）。
    pub const SETTINGS_POLICIES: &str = "/api/harness/settings/policies";
    /// 管理端：API Key 列表/新增/删除（需管理 token 或回环）。
    pub const SETTINGS_API_KEYS: &str = "/api/harness/settings/api-keys";
    /// 桌面端：待回答问题列表。
    pub const QUESTIONS_PENDING: &str = "/api/harness/questions/runtime/pending";
    /// 桌面端：提交回答（桌面实际调用路径）。
    pub const QUESTIONS_ANSWER: &str = "/api/harness/questions/runtime/{question_id}/answer";
    /// 桌面端：提交回答（设计文档路径）。
    pub const QUESTIONS_ANSWER_DESIGN: &str = "/api/harness/questions/{question_id}/answer";
    /// 桌面端：跳过问题（设计文档路径）。
    pub const QUESTIONS_SKIP: &str = "/api/harness/questions/{question_id}/skip";
    /// 桌面端：激活插件。
    pub const PLUGIN_ACTIVATE: &str = "/api/harness/plugins/activate";
    /// 桌面端：启用插件。
    pub const PLUGIN_ENABLE: &str = "/api/harness/plugins/{plugin_id}/enable";
    /// 桌面端：停用插件。
    pub const PLUGIN_DISABLE: &str = "/api/harness/plugins/{plugin_id}/disable";
    /// 桌面端：单插件热重载（停用 → 重读清单 → 激活）。
    pub const PLUGIN_RELOAD: &str = "/api/harness/plugins/{plugin_id}/reload";
    /// 桌面端：卸载插件（本版拒绝）。
    pub const PLUGIN_UNINSTALL: &str = "/api/harness/plugins/{plugin_id}/uninstall";
    /// 桌面端：JAR 分析（本版拒绝）。
    pub const PLUGIN_ANALYZE_JAR: &str = "/api/harness/plugins/analyze-jar";
    /// 桌面端：Maven 分析（本版拒绝）。
    pub const PLUGIN_ANALYZE_MAVEN: &str = "/api/harness/plugins/analyze-maven";
    /// 桌面端兼容面兜底：未实现的 `/api/harness/**` 路径返回降级响应。
    pub const HARNESS_FALLBACK: &str = "/api/harness/{*path}";
    /// 安装并激活插件。
    pub const PLUGIN_INSTALL: &str = "/api/harness/plugins/install";
    /// 列出插件状态。
    pub const PLUGIN_LIST: &str = "/api/harness/plugins";
    /// 停用插件。
    pub const PLUGIN_DEACTIVATE: &str = "/api/harness/plugins/{plugin_id}/deactivate";
}

/// SSE 心跳注释行，不计入业务事件。
pub const SSE_KEEPALIVE: &str = ":keepalive";

pub use auth::{AuthConfig, Tenant};
pub use error::HttpError;
pub use router::{AppState, build_router, serve, serve_with_listener};
pub use sse::{RunEventStream, channel, sse_response, sse_response_with_budget};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_are_absolute() {
        assert!(routes::HEALTH.starts_with('/'));
        assert!(routes::AGENT_STREAM.starts_with("/api/"));
        assert!(routes::SESSIONS_EVENTS.starts_with("/api/sessions/"));
        assert!(routes::SESSIONS_EVENTS.ends_with("/events"));
        assert_eq!(SSE_KEEPALIVE, ":keepalive");
    }
}
