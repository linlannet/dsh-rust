//! 人工提问工具。
//!
//! 该工具只用于向模型声明能力：实际执行由 `dsh-case` 的 runner 拦截并挂起运行，
//! 不会走到 [`Tool::call`]。若被直接调用说明装配有误，返回内部错误。

use dsh_domain::Tool;
use dsh_types::{
    ASK_USER_QUESTION_TOOL, Error, ErrorCode, JsonSchema, JsonValue, ToolDescriptor,
    ToolEnvironmentMode,
};

/// 向用户提问并等待回答的占位工具。
#[derive(Debug, Default)]
pub struct AskUserQuestionTool;

impl Tool for AskUserQuestionTool {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor::new(
            ASK_USER_QUESTION_TOOL,
            "Ask the user one or more questions and wait for answers. Use this when required information is missing instead of guessing.",
            JsonSchema::from_object(serde_json::json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string", "description": "Optional stable id for this question."},
                                "question": {"type": "string", "description": "The question text."},
                                "header": {"type": "string", "description": "Short header for grouping."},
                                "multiSelect": {"type": "boolean", "description": "Allow selecting multiple options."},
                                "options": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": {"type": "string"},
                                            "description": {"type": "string"}
                                        },
                                        "required": ["label"],
                                        "additionalProperties": false
                                    }
                                }
                            },
                            "required": ["question"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["questions"],
                "additionalProperties": false
            }))
            .expect("valid object schema"),
        )
        .with_environment_mode(ToolEnvironmentMode::Independent)
    }

    fn call(&self, _arguments: JsonValue) -> Result<JsonValue, Error> {
        Err(Error::new(
            ErrorCode::Internal,
            "ask_user_question must be intercepted by the runner",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_uses_contract_tool_name() {
        let descriptor = AskUserQuestionTool.descriptor();
        assert_eq!(descriptor.name, ASK_USER_QUESTION_TOOL);
        assert_eq!(descriptor.input_schema.0["required"][0], "questions");
    }

    #[test]
    fn direct_call_is_rejected() {
        let error = AskUserQuestionTool
            .call(JsonValue::Null)
            .expect_err("direct call must fail");
        assert_eq!(error.code(), ErrorCode::Internal);
    }
}
