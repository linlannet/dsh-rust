//! 人工提问运行时端点：待回答问题列表、回答与跳过。
//!
//! 同时兼容两套路径：
//! - 桌面实际调用：`POST /api/harness/questions/runtime/{id}/answer`
//! - 设计文档路径：`POST /api/harness/questions/{id}/answer|skip`

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use dsh_types::QuestionDecision;

use crate::auth::Tenant;
use crate::compat::{dto, envelope, error_response};
use crate::router::AppState;

/// `GET /api/harness/questions/runtime/pending`：返回待回答问题数组。
pub async fn pending(State(state): State<AppState>, Tenant(tenant): Tenant) -> Response {
    let pending = state.service.runs().pending_questions(tenant.as_ref());
    Json(envelope(
        pending
            .iter()
            .map(dto::RuntimeQuestion::from_ticket)
            .collect::<Vec<_>>(),
    ))
    .into_response()
}

/// 提交回答（桌面实际路径与设计路径共用）。
pub async fn answer(
    State(state): State<AppState>,
    question_id: Result<Path<String>, PathRejection>,
    payload: Result<Json<dto::AnswerQuestionRequest>, JsonRejection>,
) -> Response {
    let Path(question_id) = match question_id {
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
    resolve_question(
        &state,
        &question_id,
        QuestionDecision::Answer(request.answers),
    )
}

/// 跳过问题。
pub async fn skip(
    State(state): State<AppState>,
    question_id: Result<Path<String>, PathRejection>,
) -> Response {
    let Path(question_id) = match question_id {
        Ok(path) => path,
        Err(rejection) => {
            return error_response(dsh_types::ErrorCode::InvalidRequest, rejection.body_text());
        }
    };
    resolve_question(
        &state,
        &question_id,
        QuestionDecision::Skip {
            reason: "skipped by user".to_owned(),
        },
    )
}

fn resolve_question(state: &AppState, question_id: &str, decision: QuestionDecision) -> Response {
    match state.service.runs().resolve_question(question_id, decision) {
        Ok(_) => Json(envelope(dto::QuestionAnswerResult {
            submitted: true,
            error: None,
        }))
        .into_response(),
        Err(error) => error_response(error.code(), error.message()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_request_defaults_answers() {
        let request: dto::AnswerQuestionRequest =
            serde_json::from_str(r#"{}"#).expect("empty answers");
        assert!(request.answers.is_empty());
    }

    #[test]
    fn answer_request_parses_desktop_shape() {
        let request: dto::AnswerQuestionRequest =
            serde_json::from_str(r#"{"answers":[{"id":"q1","selected":["a"],"custom":"b"}]}"#)
                .expect("parse answers");
        assert_eq!(request.answers.len(), 1);
        assert_eq!(request.answers[0].id, "q1");
        assert_eq!(request.answers[0].selected, vec!["a".to_owned()]);
        assert_eq!(request.answers[0].custom.as_deref(), Some("b"));
    }
}
