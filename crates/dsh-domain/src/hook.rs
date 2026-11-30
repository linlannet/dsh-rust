//! 工具执行 Hook 端口。

use std::time::Duration;

use dsh_types::{Error, JsonValue};

/// Hook 裁决结果，对应 `plugin-host/hooks.invokeResult.decision`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookDecision {
    /// 放行。
    Allow,
    /// 阻断（宿主返回 `block`）。
    Block {
        /// 阻断原因。
        reason: String,
    },
    /// 拒绝（宿主返回 `deny`）。
    Deny {
        /// 拒绝原因。
        reason: String,
    },
}

impl HookDecision {
    /// 从契约字符串解析；`block` 与 `deny` 都表示阻断。
    pub fn from_contract(value: &str, reason: Option<String>) -> Option<Self> {
        let reason = reason.unwrap_or_default();
        match value {
            "allow" => Some(Self::Allow),
            "block" => Some(Self::Block { reason }),
            "deny" => Some(Self::Deny { reason }),
            _ => None,
        }
    }

    /// 是否阻断工具执行。
    pub fn blocks(&self) -> bool {
        !matches!(self, Self::Allow)
    }
}

/// 单次 Hook 调用的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookOutcome {
    /// 裁决结果。
    pub decision: HookDecision,
    /// 耗时。
    pub duration: Duration,
}

impl HookOutcome {
    /// 构造放行结果。
    pub fn allow(duration: Duration) -> Self {
        Self {
            decision: HookDecision::Allow,
            duration,
        }
    }

    /// 是否阻断工具执行。
    pub fn blocks(&self) -> bool {
        self.decision.blocks()
    }
}

/// 工具执行前后的裁决端口。
///
/// 签名为同步：实现方负责超时与阻塞桥接，且必须在故障时放行（fail-open）；
/// 调用方以 `spawn_blocking` 执行，避免占用异步运行时。
pub trait ToolHook: Send + Sync {
    /// 工具执行前调用。
    fn before(&self, tool: &str, arguments: &JsonValue) -> HookOutcome;

    /// 工具执行后调用；仅用于通知，其结果不改变已完成的结果。
    fn after(&self, tool: &str, result: &Result<JsonValue, Error>) -> HookOutcome;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_contract_decisions() {
        assert_eq!(
            HookDecision::from_contract("allow", None),
            Some(HookDecision::Allow)
        );
        assert_eq!(
            HookDecision::from_contract("block", Some("disabled".to_string())),
            Some(HookDecision::Block {
                reason: "disabled".to_string()
            })
        );
        assert_eq!(
            HookDecision::from_contract("deny", None),
            Some(HookDecision::Deny {
                reason: String::new()
            })
        );
        assert_eq!(HookDecision::from_contract("skip", None), None);
    }

    #[test]
    fn block_and_deny_are_blocking() {
        assert!(!HookDecision::Allow.blocks());
        assert!(
            HookDecision::Block {
                reason: String::new()
            }
            .blocks()
        );
        assert!(
            HookDecision::Deny {
                reason: String::new()
            }
            .blocks()
        );
        assert!(!HookOutcome::allow(Duration::from_millis(1)).blocks());
    }
}
