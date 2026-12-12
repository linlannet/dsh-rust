//! 运行期工具策略：包装可热更新的 `ToolPolicy` 与审批超时配置。

use std::sync::RwLock;
use std::time::Duration;

use dsh_types::{JsonValue, PolicyDecision, TimeoutAction, ToolPolicy};

/// 运行期策略容器。
pub struct ToolPolicyRuntime {
    policy: RwLock<ToolPolicy>,
    approval_timeout: Duration,
    on_timeout: TimeoutAction,
}

impl ToolPolicyRuntime {
    /// 构造策略运行时。
    pub fn new(policy: ToolPolicy, approval_timeout: Duration, on_timeout: TimeoutAction) -> Self {
        Self {
            policy: RwLock::new(policy),
            approval_timeout,
            on_timeout,
        }
    }

    /// 判定一次工具调用。
    pub fn evaluate(&self, tool: &str, arguments: &JsonValue) -> PolicyDecision {
        self.policy
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .evaluate(tool, arguments)
    }

    /// 当前策略快照。
    pub fn snapshot(&self) -> ToolPolicy {
        self.policy
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// 运行时替换策略。
    pub fn replace(&self, policy: ToolPolicy) {
        *self
            .policy
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = policy;
    }

    /// 审批等待超时。
    pub fn approval_timeout(&self) -> Duration {
        self.approval_timeout
    }

    /// 审批超时动作。
    pub fn on_timeout(&self) -> TimeoutAction {
        self.on_timeout
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use dsh_types::{PolicyAction, PolicyDecision, PolicyRule, TimeoutAction, ToolPolicy};

    use super::*;

    #[test]
    fn evaluate_snapshot_and_replace() {
        let runtime = ToolPolicyRuntime::new(
            ToolPolicy::default(),
            Duration::from_secs(30),
            TimeoutAction::Deny,
        );
        assert_eq!(
            runtime.evaluate("clock", &JsonValue::Null),
            PolicyDecision::Allow
        );
        assert_eq!(runtime.approval_timeout(), Duration::from_secs(30));
        assert_eq!(runtime.on_timeout(), TimeoutAction::Deny);

        runtime.replace(ToolPolicy {
            rules: vec![PolicyRule {
                tool: "clock".to_owned(),
                action: PolicyAction::Deny,
                arguments: Vec::new(),
                reason: Some("no clock".to_owned()),
            }],
            default: PolicyAction::Allow,
        });
        assert_eq!(
            runtime.evaluate("clock", &JsonValue::Null),
            PolicyDecision::Deny {
                reason: "no clock".to_owned()
            }
        );
        assert_eq!(runtime.snapshot().rules.len(), 1);
    }
}
