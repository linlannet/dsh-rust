//! 插件宿主相关值对象。
//!
//! 字段以 `contracts/v1/plugin-host/lifecycle.schema.json` 为准。

use serde::{Deserialize, Serialize};

use crate::ids::Id;

/// 插件标识。
pub type PluginId = Id;

/// 插件生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    /// 已安装，未加载。
    Installed,
    /// 已激活并注册工具。
    Active,
    /// 已停用。
    Inactive,
    /// 失败，只能通过重新安装恢复。
    Failed,
}

impl PluginState {
    /// 契约字符串。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Active => "active",
            Self::Inactive => "inactive",
            Self::Failed => "failed",
        }
    }

    /// 从契约字符串解析；未知值返回 `None`。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "installed" => Some(Self::Installed),
            "active" => Some(Self::Active),
            "inactive" => Some(Self::Inactive),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// 插件状态视图，对应 `lifecycle.pluginStatus`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginStatus {
    /// 插件标识。
    pub plugin_id: PluginId,
    /// 当前状态。
    pub state: PluginState,
    /// 插件版本。
    pub version: String,
    /// 已注册工具数量。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tools: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_state_uses_contract_strings() {
        let states = [
            PluginState::Installed,
            PluginState::Active,
            PluginState::Inactive,
            PluginState::Failed,
        ];
        for state in states {
            let text = state.as_str();
            assert_eq!(PluginState::parse(text), Some(state));
            assert_eq!(
                serde_json::to_value(state).expect("serialize"),
                serde_json::json!(text)
            );
        }
        assert_eq!(PluginState::parse("archived"), None);
    }

    #[test]
    fn plugin_status_serializes_contract_keys() {
        let status = PluginStatus {
            plugin_id: Id::parse("sample-plugin").expect("plugin id"),
            state: PluginState::Active,
            version: "0.1.0".to_string(),
            tools: 2,
        };
        let json = serde_json::to_value(&status).expect("serialize");
        assert_eq!(json["pluginId"], "sample-plugin");
        assert_eq!(json["state"], "active");
        assert_eq!(json["version"], "0.1.0");
        assert_eq!(json["tools"], 2);

        let empty = PluginStatus { tools: 0, ..status };
        let json = serde_json::to_value(&empty).expect("serialize");
        assert!(json.get("tools").is_none(), "数量为 0 时省略可选字段");
    }
}
