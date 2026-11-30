//! 桌面端兼容层 DTO：字段名与 `dsh-desktop/src/types.ts` 对齐（camelCase）。
//!
//! P2 阶段定义桌面侧数据形状；P3/P4/P5 再填充真实数据来源。

use dsh_domain::ModelChannel;
use dsh_types::{AgentId, ApprovalTicket, QuestionAnswer, QuestionTicket};
use serde::{Deserialize, Serialize};

/// 桌面端统一响应信封：`{code, info, data}`。
///
/// 成功 `code = "00000"`；错误使用 A 编码（如 `A0401`），`info` 为用户可读信息，`data` 为 null。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiEnvelope<T> {
    /// 业务码：成功 "00000"，错误 A0xxx。
    pub code: &'static str,
    /// 人类可读信息；成功通常为 "ok"。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info: Option<String>,
    /// 业务数据。
    pub data: T,
}

/// 会话摘要（桌面会话列表项），对齐 `SessionSummary`。
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    /// 归属 Agent。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// 会话 ID。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 标题。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 最后一条消息预览。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
    /// 使用的模型编码。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_code: Option<String>,
    /// 更新时间（ISO-8601）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// 创建时间（ISO-8601）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// 归属工作空间。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// 会话列表响应数据。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionList {
    /// 会话摘要列表。
    pub sessions: Vec<SessionSummary>,
}

/// `GET /api/harness/config/effective` 的数据体。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigEffective {
    /// 运行时版本。
    pub version: String,
    /// 契约版本。
    pub contract_version: String,
    /// 运行时标识。
    pub runtime: &'static str,
    /// 能力声明列表。
    pub capabilities: Vec<&'static str>,
}

/// 单条对话消息（桌面会话历史），对齐 `ConversationMessage`。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationMessage {
    /// 角色：user/assistant/tool/system。
    pub role: String,
    /// 文本内容。
    pub content: String,
    /// 推理内容。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// 工具调用名。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// 工具调用 ID。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// 工具参数。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<serde_json::Value>,
    /// 工具结果文本。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// 工具状态。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// 工具耗时（毫秒）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// 消息时间。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// 桌面端 `POST /api/agent/stream` 请求体（`message` 形态，与原生 `content` 数组并存）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopStreamRequest {
    /// 目标 Agent。
    pub agent_id: AgentId,
    /// 用户输入文本。
    pub message: String,
    /// 渠道编码（骨架阶段忽略）。
    #[serde(default)]
    pub channel_code: Option<String>,
    /// 工作目录（骨架阶段忽略）。
    #[serde(default)]
    pub cwd: Option<String>,
    /// 审批模式（骨架阶段忽略）。
    #[serde(default)]
    pub approval_mode: Option<String>,
    /// 推理强度（骨架阶段忽略）。
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// 图片 data URL（骨架阶段忽略）。
    #[serde(default)]
    pub images: Option<Vec<String>>,
    /// 额外沙箱根（骨架阶段忽略）。
    #[serde(default)]
    pub sandbox_roots: Option<Vec<String>>,
}

/// 插件状态项，对齐 `HarnessPlugin`。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessPlugin {
    /// 插件 ID。
    pub plugin_id: String,
    /// 展示名。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// 插件版本。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_version: Option<String>,
    /// 状态。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// 工作区条目，对齐 `WorkspaceEntry`。
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceEntry {
    /// 工作区名称。
    pub name: String,
    /// 绝对路径。
    pub path: String,
    /// 是否为本地工作区。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local: Option<bool>,
    /// 父路径。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_path: Option<String>,
}

/// 模型配置项，对齐 `ModelSetting`。
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSetting {
    /// 渠道编码。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_code: Option<String>,
    /// 展示名。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// 供应商编码。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_code: Option<String>,
    /// 模型编码。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_code: Option<String>,
    /// 基址。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// 密钥引用。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_ref: Option<String>,
    /// 协议。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// 是否启用。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// 是否当前生效。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    /// 更新时间。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

impl ModelSetting {
    /// 由领域渠道投影为桌面 DTO；`active` 按当前快照判定。
    pub fn from_channel(channel: &ModelChannel, active: bool) -> Self {
        Self {
            channel_code: Some(channel.channel_code.clone()),
            display_name: Some(channel.display_name.clone()),
            provider_code: Some(channel.provider_code.clone()),
            model_code: Some(channel.model_code.clone().unwrap_or_default()),
            base_url: channel.base_url.clone(),
            api_key_ref: channel.api_key_ref.clone(),
            protocol: Some(channel.protocol.clone()),
            enabled: Some(channel.enabled),
            active: Some(active),
            updated_at: Some(channel.updated_at.clone()),
        }
    }

    /// 运行时可用模型投影：仅四项展示字段，不含 key/baseUrl。
    pub fn available(channel: &ModelChannel, active: bool) -> Self {
        Self {
            channel_code: Some(channel.channel_code.clone()),
            display_name: Some(channel.display_name.clone()),
            provider_code: Some(channel.provider_code.clone()),
            model_code: Some(channel.model_code.clone().unwrap_or_default()),
            active: Some(active),
            ..Default::default()
        }
    }
}

/// `POST /api/harness/settings/models` 请求体。
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveModelSettingRequest {
    /// 渠道编码；空表示新增并由服务端生成。
    #[serde(default)]
    pub channel_code: Option<String>,
    /// 用户可见名称（必填）。
    #[serde(default)]
    pub display_name: String,
    /// 供应商编码，缺省 `custom`。
    #[serde(default)]
    pub provider_code: Option<String>,
    /// 模型编码。
    #[serde(default)]
    pub model_code: Option<String>,
    /// 上游基址。
    #[serde(default)]
    pub base_url: Option<String>,
    /// API Key（明文）。
    #[serde(default)]
    pub api_key_ref: Option<String>,
    /// 协议编码，缺省 `openai`。
    #[serde(default)]
    pub protocol: Option<String>,
    /// 是否启用。
    #[serde(default)]
    pub enabled: bool,
}

/// `POST /api/harness/settings/models/active` 请求体。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivateModelSettingRequest {
    /// 目标渠道编码。
    pub channel_code: String,
}

/// `POST /api/harness/settings/models/discover` 请求体。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverModelsRequest {
    /// 上游基址（必填）。
    pub base_url: String,
    /// API Key（可选）。
    #[serde(default)]
    pub api_key_ref: Option<String>,
    /// 协议编码（openai/anthropic/ollama）。
    #[serde(default)]
    pub protocol: Option<String>,
}

/// 待审批项，对齐桌面 `RuntimeApproval`。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeApproval {
    /// 审批单 ID。
    pub approval_id: String,
    /// 会话 ID。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 工具名。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// 展示用命令（取参数中的 `command`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_command: Option<String>,
    /// 调用参数。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<serde_json::Value>,
    /// 创建时间。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

impl RuntimeApproval {
    /// 由审批单投影为桌面 DTO。
    pub fn from_ticket(ticket: &ApprovalTicket) -> Self {
        let display_command = ticket
            .arguments
            .get("command")
            .and_then(|value| value.as_str())
            .map(str::to_owned);
        Self {
            approval_id: ticket.id.clone(),
            session_id: ticket.session_id.as_ref().map(|id| id.as_str().to_owned()),
            tool_name: Some(ticket.tool_name.clone()),
            display_command,
            arguments: Some(ticket.arguments.clone()),
            created_at: Some(ticket.created_at.clone()),
        }
    }
}

/// 桌面 `POST /api/harness/approvals/runtime/{id}/resolve` 请求体。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveApprovalRequest {
    /// 决策：`ALLOW_ONCE`/`ALLOW_SESSION`/`DENY`/`CANCEL`。
    pub verdict: String,
    /// 批准时可携带修改后的参数。
    #[serde(default)]
    pub arguments: Option<serde_json::Value>,
    /// 拒绝原因。
    #[serde(default)]
    pub reason: Option<String>,
}

/// 审批决策结果。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalResolution {
    /// 审批单 ID。
    pub approval_id: String,
    /// 决策后的状态。
    pub status: String,
}

/// 问题选项，对齐桌面 `RuntimeQuestionItem.options`。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeQuestionOption {
    /// 选项展示文本。
    pub label: String,
    /// 选项说明。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// 单个问题项，对齐桌面 `RuntimeQuestionItem`。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeQuestionItem {
    /// 问题项 ID。
    pub id: String,
    /// 问题正文。
    pub question: String,
    /// 分组标题。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// 可选项。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<RuntimeQuestionOption>>,
    /// 是否多选。
    pub multi_select: bool,
}

/// 待回答问题，对齐桌面 `RuntimeQuestion`。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeQuestion {
    /// 问题单 ID。
    pub question_id: String,
    /// 归属 Agent（本版未单独记录）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// 问题项列表。
    pub questions: Vec<RuntimeQuestionItem>,
    /// 创建时间。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

impl RuntimeQuestion {
    /// 由问题单投影为桌面 DTO。
    pub fn from_ticket(ticket: &QuestionTicket) -> Self {
        Self {
            question_id: ticket.id.clone(),
            agent_id: None,
            questions: ticket
                .questions
                .iter()
                .map(|item| RuntimeQuestionItem {
                    id: item.id.clone(),
                    question: item.question.clone(),
                    header: item.header.clone(),
                    options: item.options.as_ref().map(|options| {
                        options
                            .iter()
                            .map(|option| RuntimeQuestionOption {
                                label: option.label.clone(),
                                description: option.description.clone(),
                            })
                            .collect()
                    }),
                    multi_select: item.multi_select,
                })
                .collect(),
            created_at: Some(ticket.created_at.clone()),
        }
    }
}

/// 桌面 `POST /api/harness/questions/runtime/{id}/answer` 请求体。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnswerQuestionRequest {
    /// 每个问题项的回答。
    #[serde(default)]
    pub answers: Vec<QuestionAnswer>,
}

/// 问题回答/跳过结果，对齐桌面 `{submitted,error?}`。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionAnswerResult {
    /// 是否已提交。
    pub submitted: bool,
    /// 失败原因。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
