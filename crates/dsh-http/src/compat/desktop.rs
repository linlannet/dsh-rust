//! 桌面兼容面处理器：会话列表、会话消息（`/api/harness/console/**`）。
//!
//! 只做投影与分页，不重复实现业务；数据来自 `AgentService`（已带租户过滤）。

use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use dsh_domain::{ChatMessage, Role, Session};
use dsh_types::SessionId;
use serde::Deserialize;

use crate::auth::Tenant;
use crate::compat::{dto, envelope, error_response};
use crate::router::AppState;

/// 会话列表分页参数。
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionsQuery {
    /// 单页条数，默认 200、上限 1000。
    #[serde(default)]
    pub limit: Option<i64>,
    /// 跳过条数，默认 0。
    #[serde(default)]
    pub offset: Option<i64>,
}

const SESSIONS_DEFAULT_LIMIT: i64 = 200;
const SESSIONS_MAX_LIMIT: i64 = 1000;

/// `GET /api/harness/console/sessions?limit&offset`：投影会话摘要数组。
pub async fn sessions(
    State(state): State<AppState>,
    Tenant(tenant): Tenant,
    query: Result<Query<SessionsQuery>, QueryRejection>,
) -> Response {
    let Query(query) = match query {
        Ok(query) => query,
        Err(rejection) => return invalid_request(rejection.body_text()),
    };
    let limit = match query.limit {
        None => SESSIONS_DEFAULT_LIMIT,
        Some(value) if (1..=SESSIONS_MAX_LIMIT).contains(&value) => value,
        Some(value) => {
            return invalid_request(format!(
                "limit must be between 1 and {SESSIONS_MAX_LIMIT}, got {value}"
            ));
        }
    };
    let offset = match query.offset {
        None => 0,
        Some(value) if value >= 0 => value,
        Some(value) => {
            return invalid_request(format!("offset must be zero or positive, got {value}"));
        }
    };

    match state
        .service
        .list_sessions(tenant.as_ref(), limit as usize, offset as usize)
        .await
    {
        Ok(sessions) => {
            Json(envelope(sessions.iter().map(summary).collect::<Vec<_>>())).into_response()
        }
        Err(error) => error_response(error.code(), error.message()),
    }
}

/// `GET /api/harness/console/sessions/{sessionId}/messages`：投影会话历史消息数组。
pub async fn messages(
    State(state): State<AppState>,
    Tenant(tenant): Tenant,
    session_id: Result<Path<SessionId>, PathRejection>,
) -> Response {
    let Path(session_id) = match session_id {
        Ok(path) => path,
        Err(rejection) => return invalid_request(rejection.body_text()),
    };
    match state
        .service
        .get_session(&session_id, tenant.as_ref())
        .await
    {
        Ok(Some(session)) => Json(envelope(
            session
                .messages
                .iter()
                .map(conversation_message)
                .collect::<Vec<_>>(),
        ))
        .into_response(),
        Ok(None) => error_response(
            dsh_types::ErrorCode::NotFound,
            format!("session not found: {session_id}"),
        ),
        Err(error) => error_response(error.code(), error.message()),
    }
}

/// 会话摘要投影：标题取会话标题或首条用户消息（40 字），`lastMessage` 取末条消息（80 字）。
fn summary(session: &Session) -> dto::SessionSummary {
    let title = session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(|title| truncate(title, 40))
        .or_else(|| {
            session
                .messages
                .iter()
                .find(|message| message.role == Role::User)
                .map(|message| truncate(&message.as_text(), 40))
        })
        .unwrap_or_else(|| "新会话".to_owned());
    let last_message = session
        .messages
        .iter()
        .rev()
        .map(ChatMessage::as_text)
        .find(|text| !text.trim().is_empty())
        .map(|text| truncate(&text, 80));
    dto::SessionSummary {
        agent_id: Some(session.id.as_str().to_owned()),
        session_id: Some(session.id.as_str().to_owned()),
        title: Some(title),
        last_message,
        model_code: None,
        updated_at: Some(session.updated_at.clone()),
        created_at: Some(session.created_at.clone()),
        workspace_id: None,
    }
}

/// 单条消息投影：角色 + 纯文本，工具调用元数据在 0.2.2 存储中未持久化，暂不填充。
fn conversation_message(message: &ChatMessage) -> dto::ConversationMessage {
    dto::ConversationMessage {
        role: role_str(message.role).to_owned(),
        content: message.as_text(),
        reasoning: None,
        tool_name: None,
        call_id: None,
        arguments: None,
        result: None,
        status: None,
        duration_ms: None,
        created_at: None,
    }
}

fn role_str(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn invalid_request(message: impl Into<String>) -> Response {
    error_response(dsh_types::ErrorCode::InvalidRequest, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_types::{ContentBlock, SessionId};

    #[test]
    fn summary_prefers_title_then_first_user_message() {
        let mut session = Session::new(SessionId::parse("sess-1").expect("id"));
        session.messages = vec![
            ChatMessage::text(Role::User, "第一条用户消息"),
            ChatMessage::text(Role::Assistant, "回答"),
        ];
        let projected = summary(&session);
        assert_eq!(projected.title.as_deref(), Some("第一条用户消息"));
        assert_eq!(projected.last_message.as_deref(), Some("回答"));
        assert_eq!(projected.agent_id.as_deref(), Some("sess-1"));

        session.title = Some("显式标题".to_owned());
        assert_eq!(summary(&session).title.as_deref(), Some("显式标题"));
    }

    #[test]
    fn summary_truncates_long_text() {
        let mut session = Session::new(SessionId::parse("sess-1").expect("id"));
        session.messages = vec![ChatMessage {
            role: Role::User,
            content: vec![ContentBlock::text("字".repeat(100))],
        }];
        let projected = summary(&session);
        let title = projected.title.expect("title");
        assert_eq!(title.chars().count(), 41, "40 字 + 省略号");
        assert!(title.ends_with('…'));
    }

    #[test]
    fn empty_session_uses_default_title() {
        let session = Session::new(SessionId::parse("sess-1").expect("id"));
        let projected = summary(&session);
        assert_eq!(projected.title.as_deref(), Some("新会话"));
        assert!(projected.last_message.is_none());
    }
}
