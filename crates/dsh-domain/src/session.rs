use dsh_types::{RunId, SessionId, TenantId, now_rfc3339};

use crate::model::ChatMessage;

/// 会话聚合的骨架形态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// 会话标识。
    pub id: SessionId,
    /// 可选标题。
    pub title: Option<String>,
    /// 消息历史（内存）。
    pub messages: Vec<ChatMessage>,
    /// 当前运行。
    pub active_run: Option<RunId>,
    /// 创建时间（UTC ISO-8601）。
    pub created_at: String,
    /// 最近更新时间（UTC ISO-8601）。
    pub updated_at: String,
    /// 归属租户；`None` 表示未启用多租户时的历史/默认会话。
    pub tenant: Option<TenantId>,
}

impl Session {
    /// 创建无标题会话，时间戳取当前时刻，租户未设置。
    pub fn new(id: SessionId) -> Self {
        let now = now_rfc3339();
        Self {
            id,
            title: None,
            messages: Vec::new(),
            active_run: None,
            created_at: now.clone(),
            updated_at: now,
            tenant: None,
        }
    }

    /// 设置归属租户（链式）。
    pub fn with_tenant(mut self, tenant: Option<TenantId>) -> Self {
        self.tenant = tenant;
        self
    }

    /// 消息条数，用于会话元数据投影。
    pub fn message_count(&self) -> usize {
        self.messages.len()
    }
}
