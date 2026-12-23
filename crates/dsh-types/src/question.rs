//! 人工提问类型与挂起单据。
//!
//! 与审批共用 `RunRegistry` 的挂起机制，但使用独立的问题表与决策类型。
//! 数据形状对齐桌面 `RuntimeQuestion`（问题项为数组）。

use serde::{Deserialize, Serialize};

use crate::{RunId, SessionId, TenantId};

/// 问题选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionOption {
    /// 选项展示文本。
    pub label: String,
    /// 选项说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// 单个问题项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionItem {
    /// 问题项 ID；模型未提供时由网关生成。
    pub id: String,
    /// 问题正文。
    pub question: String,
    /// 分组标题。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// 可选项；为空表示自由输入。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<QuestionOption>>,
    /// 是否多选。
    #[serde(default)]
    pub multi_select: bool,
}

/// 问题状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuestionStatus {
    /// 待回答。
    Pending,
    /// 已回答。
    Answered,
    /// 已跳过（用户跳过或超时）。
    Skipped,
}

impl QuestionStatus {
    /// 稳定字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Answered => "answered",
            Self::Skipped => "skipped",
        }
    }
}

/// 一次提问的挂起单据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionTicket {
    /// 问题单 ID。
    pub id: String,
    /// 所属运行。
    pub run_id: RunId,
    /// 所属会话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// 归属租户。
    pub tenant_id: TenantId,
    /// 问题项列表。
    pub questions: Vec<QuestionItem>,
    /// 创建时间（RFC3339）。
    pub created_at: String,
    /// 当前状态。
    pub status: QuestionStatus,
    /// 解决时间（RFC3339）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

/// 单个问题的用户回答。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionAnswer {
    /// 对应问题项 ID。
    pub id: String,
    /// 选中的选项文本。
    #[serde(default)]
    pub selected: Vec<String>,
    /// 自定义回答。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

/// 阻塞提问的超时观察值（对齐上游 0.3.0-rc.2 `watchTimeout`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionTimeoutView {
    /// 剩余毫秒；已 hold 时为 `None`。
    pub remaining_ms: Option<u64>,
    /// 是否已永久取消本次超时。
    pub held: bool,
}

/// 提问决策。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionDecision {
    /// 用户已回答。
    Answer(Vec<QuestionAnswer>),
    /// 跳过（用户跳过、超时或关闭）。
    Skip {
        /// 跳过原因。
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_item_uses_desktop_field_names() {
        let item = QuestionItem {
            id: "q1".to_owned(),
            question: "选择目录？".to_owned(),
            header: Some("目录".to_owned()),
            options: Some(vec![QuestionOption {
                label: "/tmp".to_owned(),
                description: Some("临时目录".to_owned()),
            }]),
            multi_select: true,
        };
        let json = serde_json::to_value(&item).expect("serialize");
        assert_eq!(json["multiSelect"], true);
        assert_eq!(json["options"][0]["label"], "/tmp");
        assert_eq!(json["options"][0]["description"], "临时目录");
    }

    #[test]
    fn answer_defaults_selected_and_custom() {
        let answer: QuestionAnswer = serde_json::from_str(r#"{"id":"q1"}"#).expect("deserialize");
        assert!(answer.selected.is_empty());
        assert!(answer.custom.is_none());

        let json = serde_json::to_value(&answer).expect("serialize");
        assert_eq!(json["id"], "q1");
        assert!(json.get("custom").is_none());
    }

    #[test]
    fn status_strings_are_stable() {
        assert_eq!(QuestionStatus::Pending.as_str(), "pending");
        assert_eq!(QuestionStatus::Answered.as_str(), "answered");
        assert_eq!(QuestionStatus::Skipped.as_str(), "skipped");
    }
}
