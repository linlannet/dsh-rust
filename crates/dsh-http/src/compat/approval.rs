//! 审批运行时端点：待审批列表与决策。
//!
//! 同时兼容两套路径：
//! - 桌面实际调用：`POST /api/harness/approvals/runtime/{id}/resolve`
//! - 设计文档路径：`POST /api/harness/approvals/{id}/approve|reject`

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use dsh_types::{ApprovalDecision, JsonValue};
use serde::Deserialize;

use crate::auth::Tenant;
use crate::compat::{dto, envelope, error_response};
use crate::router::AppState;

/// `GET /api/harness/approvals/runtime/pending`：返回待审批单数组。
pub async fn pending(State(state): State<AppState>, Tenant(tenant): Tenant) -> Response {
    let pending = state.service.runs().pending_approvals(tenant.as_ref());
    Json(envelope(
        pending
            .iter()
            .map(dto::RuntimeApproval::from_ticket)
            .collect::<Vec<_>>(),
    ))
    .into_response()
}

/// `POST /api/harness/approvals/runtime/{approvalId}/resolve`：桌面实际决策路径。
pub async fn resolve(
    State(state): State<AppState>,
    approval_id: Result<Path<String>, PathRejection>,
    payload: Result<Json<dto::ResolveApprovalRequest>, JsonRejection>,
) -> Response {
    let Path(approval_id) = match approval_id {
        Ok(path) => path,
        Err(rejection) => {
            return error_response(dsh_types::ErrorCode::InvalidRequest, rejection.body_text());
        }
    };
    let Json(request) = match payload {
        Ok(payload) => payload,
        Err(rejection) => {
            return error_response(dsh_types::ErrorCode::InvalidRequest, rejection.body_text());
        }
    };
    let Some((decision, cancel)) =
        decision_from_verdict(&request.verdict, request.arguments, request.reason)
    else {
        return error_response(
            dsh_types::ErrorCode::InvalidRequest,
            format!("unknown approval verdict: {}", request.verdict),
        );
    };
    resolve_ticket(&state, &approval_id, decision, cancel)
}

/// 设计文档路径：`POST /api/harness/approvals/{id}/approve`。
pub async fn approve(
    State(state): State<AppState>,
    approval_id: Result<Path<String>, PathRejection>,
    payload: Result<Json<ApproveRequest>, JsonRejection>,
) -> Response {
    decide(&state, approval_id, payload, true)
}

/// 设计文档路径：`POST /api/harness/approvals/{id}/reject`。
pub async fn reject(
    State(state): State<AppState>,
    approval_id: Result<Path<String>, PathRejection>,
    payload: Result<Json<RejectRequest>, JsonRejection>,
) -> Response {
    decide(&state, approval_id, payload, false)
}

/// `approve` 请求体。
#[derive(Debug, Deserialize)]
pub struct ApproveRequest {
    /// 修改后的参数。
    #[serde(default)]
    pub arguments: Option<JsonValue>,
}

/// `reject` 请求体。
#[derive(Debug, Deserialize)]
pub struct RejectRequest {
    /// 拒绝原因。
    #[serde(default)]
    pub reason: Option<String>,
}

fn decide<T>(
    state: &AppState,
    approval_id: Result<Path<String>, PathRejection>,
    payload: Result<Json<T>, JsonRejection>,
    approved: bool,
) -> Response
where
    T: DecisionPayload,
{
    let Path(approval_id) = match approval_id {
        Ok(path) => path,
        Err(rejection) => {
            return error_response(dsh_types::ErrorCode::InvalidRequest, rejection.body_text());
        }
    };
    let Json(request) = match payload {
        Ok(payload) => payload,
        Err(rejection) => {
            return error_response(dsh_types::ErrorCode::InvalidRequest, rejection.body_text());
        }
    };
    let decision = if approved {
        ApprovalDecision::Approve {
            arguments: request.into_arguments(),
        }
    } else {
        ApprovalDecision::Reject {
            reason: request.into_reason(),
        }
    };
    resolve_ticket(state, &approval_id, decision, false)
}

/// 把不同请求体统一投影为决策参数。
trait DecisionPayload {
    fn into_arguments(self) -> Option<JsonValue>;
    fn into_reason(self) -> String;
}

impl DecisionPayload for ApproveRequest {
    fn into_arguments(self) -> Option<JsonValue> {
        self.arguments
    }

    fn into_reason(self) -> String {
        String::new()
    }
}

impl DecisionPayload for RejectRequest {
    fn into_arguments(self) -> Option<JsonValue> {
        None
    }

    fn into_reason(self) -> String {
        self.reason.unwrap_or_default()
    }
}

/// 执行决策并返回统一信封。
fn resolve_ticket(
    state: &AppState,
    approval_id: &str,
    decision: ApprovalDecision,
    cancel_run: bool,
) -> Response {
    let runs = state.service.runs();
    match runs.resolve_approval(approval_id, decision) {
        Ok(ticket) => {
            if cancel_run {
                let _ = runs.cancel_run(&ticket.run_id);
            }
            Json(envelope(dto::ApprovalResolution {
                approval_id: ticket.id,
                status: ticket.status.as_str().to_owned(),
            }))
            .into_response()
        }
        Err(error) => error_response(error.code(), error.message()),
    }
}

/// 把桌面 verdict 映射为内部决策；返回 `(决策, 是否取消运行)`。
fn decision_from_verdict(
    verdict: &str,
    arguments: Option<JsonValue>,
    reason: Option<String>,
) -> Option<(ApprovalDecision, bool)> {
    match verdict.trim().to_ascii_uppercase().as_str() {
        "ALLOW_ONCE" | "ALLOW_SESSION" | "APPROVE" => {
            Some((ApprovalDecision::Approve { arguments }, false))
        }
        "DENY" | "REJECT" => Some((
            ApprovalDecision::Reject {
                reason: reason.unwrap_or_default(),
            },
            false,
        )),
        "CANCEL" => Some((
            ApprovalDecision::Reject {
                reason: reason.unwrap_or_else(|| "cancelled by user".to_owned()),
            },
            true,
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_maps_to_decisions() {
        let (decision, cancel) = decision_from_verdict("ALLOW_ONCE", None, None).expect("allow");
        assert!(matches!(decision, ApprovalDecision::Approve { .. }));
        assert!(!cancel);

        let (decision, cancel) = decision_from_verdict("DENY", None, None).expect("deny");
        assert!(matches!(decision, ApprovalDecision::Reject { .. }));
        assert!(!cancel);

        let (decision, cancel) = decision_from_verdict("CANCEL", None, None).expect("cancel");
        assert!(matches!(decision, ApprovalDecision::Reject { .. }));
        assert!(cancel);

        assert!(decision_from_verdict("unknown", None, None).is_none());
    }
}
