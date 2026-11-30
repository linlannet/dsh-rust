//! 模型渠道与运行期模型设置端口。

use std::sync::Arc;

use dsh_types::Error;
use serde::{Deserialize, Serialize};

use crate::model::{BoxFuture, ModelPort};

/// 一条模型渠道配置。
///
/// `api_key_ref` 为桌面端契约字段，实际存放用户输入的明文 API Key；
/// 日志与 `runtime/models` 不得回显。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChannel {
    /// 渠道编码；新增时为空，由服务端生成。
    pub channel_code: String,
    /// 用户可见名称。
    pub display_name: String,
    /// 供应商编码，缺省 `custom`。
    pub provider_code: String,
    /// 模型编码；为空表示尚未选定模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_code: Option<String>,
    /// 上游基址。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// API Key（明文，落盘文件需限制权限）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_ref: Option<String>,
    /// 协议编码，缺省 `openai`。
    pub protocol: String,
    /// 是否启用。
    pub enabled: bool,
    /// 最近更新时间（UTC ISO-8601）。
    pub updated_at: String,
}

impl ModelChannel {
    /// 模型编码是否可直接用于运行时展示。
    pub fn has_model_code(&self) -> bool {
        self.model_code
            .as_deref()
            .is_some_and(|code| !code.trim().is_empty())
    }
}

/// 模型配置持久化快照。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsSnapshot {
    /// 快照版本，每次保存递增。
    #[serde(default)]
    pub version: u32,
    /// 当前生效渠道编码；无可用渠道时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    /// 渠道列表（保持插入顺序）。
    #[serde(default)]
    pub channels: Vec<ModelChannel>,
}

/// 上游模型发现请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryRequest {
    /// 上游基址。
    pub base_url: String,
    /// API Key（可选）。
    pub api_key_ref: Option<String>,
    /// 协议编码（openai/anthropic/ollama）。
    pub protocol: String,
}

/// 由渠道配置构造具体模型端口的工厂。
pub trait ModelFactory: Send + Sync {
    /// 按渠道构造模型；配置不完整或协议不支持时返回错误。
    fn build(&self, channel: &ModelChannel) -> Result<Arc<dyn ModelPort>, Error>;
}

/// 上游模型列表发现端口。
pub trait ModelDiscovery: Send + Sync {
    /// 按协议请求上游模型列表并返回去重升序编码；失败不清空调用方配置。
    fn discover<'a>(
        &'a self,
        request: DiscoveryRequest,
    ) -> BoxFuture<'a, Result<Vec<String>, Error>>;
}

/// 模型配置持久化端口（同步）。
pub trait ModelStore: Send + Sync {
    /// 读取快照；文件不存在返回 `Ok(None)`，解析失败返回错误。
    fn load(&self) -> Result<Option<ModelsSnapshot>, Error>;

    /// 原子写入快照。
    fn save(&self, snapshot: &ModelsSnapshot) -> Result<(), Error>;
}
