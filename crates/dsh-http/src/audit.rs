//! 事件治理与会话审计端点（P11）。
//!
//! - `GET /api/sessions/{session_id}/export?format=jsonl|text`：导出会话事件流；
//! - `GET /api/audit/sessions?from&to&limit&offset`：只读分页审计视图。
//!
//! 两者都受租户上下文约束；跨租户会话按不存在处理。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use dsh_types::{ErrorCode, SessionEvent, SessionId};
use serde::Deserialize;

use crate::auth::Tenant;
use crate::router::AppState;

/// 导出查询参数。
#[derive(Debug, Clone, Deserialize)]
pub struct ExportQuery {
    /// 导出格式：`jsonl`（默认）或 `text`。
    #[serde(default)]
    pub format: Option<String>,
    /// 单次最多导出的时间戳数量（默认 10000，上限 100000）。
    #[serde(default)]
    pub limit: Option<usize>,
}

/// 审计查询参数。
#[derive(Debug, Clone, Deserialize)]
pub struct AuditQuery {
    /// 起始时间（RFC3339，含端点）。
    #[serde(default)]
    pub from: Option<String>,
    /// 结束时间（RFC3339，含端点）。
    #[serde(default)]
    pub to: Option<String>,
    /// 每页条数（默认 50，上限 500）。
    #[serde(default)]
    pub limit: Option<usize>,
    /// 偏移量。
    #[serde(default)]
    pub offset: Option<usize>,
}

/// `GET /api/sessions/{session_id}/export`。
pub async fn export_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Query(query): Query<ExportQuery>,
    tenant: Tenant,
) -> Response {
    let session_id = match SessionId::parse(&session_id) {
        Ok(id) => id,
        Err(error) => {
            return native_error(StatusCode::BAD_REQUEST, format!("会话 id 非法：{error}"));
        }
    };
    let format = query.format.as_deref().unwrap_or("jsonl");
    if format != "jsonl" && format != "text" {
        return native_error(
            StatusCode::BAD_REQUEST,
            format!("不支持的导出格式：{format}"),
        );
    }
    let limit = query.limit.unwrap_or(10_000).clamp(1, 100_000);
    let events = match state
        .service
        .session_events(&session_id, 0, limit, tenant.0.as_ref())
        .await
    {
        Ok(events) => events,
        Err(error) => {
            return match error.code() {
                ErrorCode::NotFound => {
                    native_error(StatusCode::NOT_FOUND, format!("会话不存在：{session_id}"))
                }
                _ => native_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    error.message().to_owned(),
                ),
            };
        }
    };

    let body = if format == "text" {
        render_text(&events)
    } else {
        render_jsonl(&events)
    };
    let filename = format!(
        "{session_id}.{}",
        if format == "text" { "txt" } else { "jsonl" }
    );
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(if format == "text" {
            "text/plain; charset=utf-8"
        } else {
            "application/x-ndjson; charset=utf-8"
        }),
    );
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

/// `GET /api/audit/sessions`。
pub async fn audit_sessions(
    State(state): State<AppState>,
    Query(query): Query<AuditQuery>,
    tenant: Tenant,
) -> Response {
    let limit = query.limit.unwrap_or(50).clamp(1, 500);
    let offset = query.offset.unwrap_or(0);
    match state
        .service
        .audit_sessions(
            tenant.0.as_ref(),
            query.from.as_deref(),
            query.to.as_deref(),
            limit,
            offset,
        )
        .await
    {
        Ok((sessions, total)) => {
            let items: Vec<serde_json::Value> = sessions
                .iter()
                .map(|(session, event_count)| {
                    serde_json::json!({
                        "sessionId": session.id.as_str(),
                        "agentId": session.id.as_str(),
                        "title": session.title.clone().unwrap_or_else(|| "新会话".to_owned()),
                        "messageCount": session.messages.len(),
                        "eventCount": event_count,
                        "activeRunId": session.active_run.as_ref().map(|id| id.as_str()),
                        "tenant": session.tenant.as_ref().map(|id| id.as_str()),
                        "createdAt": session.created_at,
                        "updatedAt": session.updated_at,
                    })
                })
                .collect();
            Json(serde_json::json!({
                "items": items,
                "total": total,
                "limit": limit,
                "offset": offset,
            }))
            .into_response()
        }
        Err(error) => native_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            error.message().to_owned(),
        ),
    }
}

fn render_jsonl(events: &[SessionEvent]) -> String {
    let mut out = String::new();
    for event in events {
        if let Ok(line) = serde_json::to_string(event) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

fn render_text(events: &[SessionEvent]) -> String {
    let mut out = String::new();
    for event in events {
        out.push_str(&event.timestamp);
        out.push('\t');
        out.push_str(&event.event_type);
        out.push('\t');
        out.push_str(&event.payload.to_string());
        out.push('\n');
    }
    out
}

fn native_error(status: StatusCode, message: String) -> Response {
    (
        status,
        Json(serde_json::json!({
            "code": status.as_u16().to_string(),
            "info": message,
            "data": serde_json::Value::Null,
        })),
    )
        .into_response()
}
