use serde::{Deserialize, Serialize};
use serde_json::Value;

/// JSON 值别名，避免领域层直接依赖 serde_json。
pub type JsonValue = Value;

/// 人工提问工具名。
///
/// 模型调用该工具时，runner 不执行工具本身，而是挂起 run 等待用户回答。
pub const ASK_USER_QUESTION_TOOL: &str = "ask_user_question";

/// 一次工具调用请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallRequest {
    /// 调用 ID，同一流内唯一。
    pub tool_call_id: String,
    /// 工具名。
    pub name: String,
    /// 参数 JSON。
    #[serde(default)]
    pub arguments: Value,
}

/// 工具执行环境声明，对齐上游 `environmentMode` 与 Java `ToolEnvironmentSupport`。
///
/// <p>纯元数据：当前 sidecar 仍在宿主机器执行全部工具调用；该声明不改变注册、调度与审批行为。</p>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolEnvironmentMode {
    /// 工具读写调用所在机器的文件系统/进程/桌面。
    Bound,
    /// 显式指定执行环境的保留位（当前无内置工具使用）。
    Explicit,
    /// 工具不触任何机器状态（缺省值）。
    Independent,
}

/// 工具输入 Schema 的 JSON 对象。
///
/// 骨架阶段只保证结构合法，不做 JSON Schema 校验。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JsonSchema(pub Value);

impl JsonSchema {
    /// 构造空对象 schema。
    pub fn empty_object() -> Self {
        Self(Value::Object(serde_json::Map::new()))
    }

    /// 从 JSON 对象构造；非对象输入返回 `None`。
    pub fn from_object(value: Value) -> Option<Self> {
        value.is_object().then_some(Self(value))
    }
}

/// Agent 可调用工具的跨进程描述。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDescriptor {
    /// 工具名，允许 `plugin__`、`mcp__` 前缀。
    pub name: String,
    /// 面向模型的说明。
    pub description: String,
    /// 参数 Schema。
    pub input_schema: JsonSchema,
    /// 输出 Schema；骨架阶段可省略。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<JsonSchema>,
    /// 执行环境声明；缺省等价于 `independent`，仅为目录元数据。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_mode: Option<ToolEnvironmentMode>,
}

impl ToolDescriptor {
    /// 构造仅含输入 Schema 的工具描述。
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: JsonSchema,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
            output_schema: None,
            environment_mode: None,
        }
    }

    /// 显式声明执行环境；不改变注册与调用行为。
    pub fn with_environment_mode(mut self, mode: ToolEnvironmentMode) -> Self {
        self.environment_mode = Some(mode);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_descriptor_fields() {
        let descriptor = ToolDescriptor::new(
            "word_count",
            "统计词频",
            JsonSchema::from_object(serde_json::json!({"type": "object"})).expect("object"),
        );
        assert_eq!(descriptor.name, "word_count");
        assert_eq!(descriptor.input_schema.0["type"], "object");
    }

    #[test]
    fn serializes_contract_field_names() {
        let descriptor = ToolDescriptor::new(
            "word_count",
            "统计词频",
            JsonSchema::from_object(serde_json::json!({"type": "object"})).expect("object"),
        );
        let json = serde_json::to_value(&descriptor).expect("serialize");
        assert_eq!(json["inputSchema"]["type"], "object");
        assert!(json.get("outputSchema").is_none());
        assert!(json.get("environmentMode").is_none());
    }

    #[test]
    fn environment_mode_is_optional_and_serializes_lowercase() {
        let schema =
            JsonSchema::from_object(serde_json::json!({"type": "object"})).expect("object");
        let legacy = serde_json::json!({
            "name": "word_count", "description": "统计词频", "inputSchema": schema.0
        });
        let descriptor: ToolDescriptor = serde_json::from_value(legacy).expect("legacy descriptor");
        assert_eq!(descriptor.environment_mode, None);

        let declared = ToolDescriptor::new("read_file", "read", schema)
            .with_environment_mode(ToolEnvironmentMode::Bound);
        assert_eq!(declared.environment_mode, Some(ToolEnvironmentMode::Bound));
        let json = serde_json::to_value(&declared).expect("serialize");
        assert_eq!(json["environmentMode"], "bound");
        assert_eq!(
            serde_json::from_value::<ToolEnvironmentMode>(serde_json::json!("independent"))
                .expect("enum"),
            ToolEnvironmentMode::Independent
        );
    }
}
