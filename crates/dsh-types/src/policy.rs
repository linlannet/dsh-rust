//! 工具策略与审批单类型。
//!
//! 策略是纯数据 + 匹配逻辑，供 `dsh-case`（运行期判定）、`dsh-http`（管理端点）
//! 与 `dsh-runtime`（启动加载）共用。

use serde::{Deserialize, Serialize};

use crate::{JsonValue, RunId, SessionId, TenantId};

/// 策略动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicyAction {
    /// 直接放行。
    Allow,
    /// 阻断。
    Deny,
    /// 生成审批单并挂起运行。
    Approve,
}

/// 审批超时动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimeoutAction {
    /// 超时后放行。
    Allow,
    /// 超时后拒绝。
    Deny,
}

impl TimeoutAction {
    /// 从配置字符串解析；`allow`/`deny` 之外返回 `None`。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "allow" => Some(Self::Allow),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

/// 参数级匹配条件。
///
/// `path` 使用点号路径（如 `path`、`args.path`）；`equals` 全等比较，
/// `prefix` 做字符串前缀比较，两者同时存在时必须都满足。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyCondition {
    /// 参数 JSON 内的点号路径。
    pub path: String,
    /// 期望的完整值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<JsonValue>,
    /// 期望的字符串前缀。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
}

/// 单条策略规则。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRule {
    /// 工具名，支持 `*` 通配。
    pub tool: String,
    /// 命中后的动作。
    pub action: PolicyAction,
    /// 参数条件；为空表示不限制参数。
    #[serde(default)]
    pub arguments: Vec<PolicyCondition>,
    /// 自定义原因，回填到错误/审批单。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// 工具策略：规则按声明顺序首个匹配生效，未命中走 `default`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolPolicy {
    /// 规则列表。
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
    /// 未命中任何规则时的默认动作。
    #[serde(default = "default_allow")]
    pub default: PolicyAction,
}

impl Default for ToolPolicy {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            default: PolicyAction::Allow,
        }
    }
}

fn default_allow() -> PolicyAction {
    PolicyAction::Allow
}

/// 策略判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    /// 放行。
    Allow,
    /// 阻断。
    Deny {
        /// 原因。
        reason: String,
    },
    /// 需要人工审批。
    Approve {
        /// 原因/规则摘要。
        reason: String,
    },
}

impl ToolPolicy {
    /// 判定一次工具调用。
    pub fn evaluate(&self, tool: &str, arguments: &JsonValue) -> PolicyDecision {
        for rule in &self.rules {
            if !tool_name_matches(&rule.tool, tool) {
                continue;
            }
            if !rule
                .arguments
                .iter()
                .all(|condition| condition_matches(condition, arguments))
            {
                continue;
            }
            let reason = rule.reason.clone().unwrap_or_default();
            return match rule.action {
                PolicyAction::Allow => PolicyDecision::Allow,
                PolicyAction::Deny => PolicyDecision::Deny { reason },
                PolicyAction::Approve => PolicyDecision::Approve { reason },
            };
        }
        match self.default {
            PolicyAction::Allow => PolicyDecision::Allow,
            PolicyAction::Deny => PolicyDecision::Deny {
                reason: format!("tool call denied by policy: {tool}"),
            },
            PolicyAction::Approve => PolicyDecision::Approve {
                reason: format!("tool call requires approval: {tool}"),
            },
        }
    }
}

/// 工具名通配匹配，仅支持 `*`（匹配任意长度，含空串）。
pub fn tool_name_matches(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0_usize, 0_usize);
    let mut star: Option<usize> = None;
    let mut resume = 0_usize;

    while n < name.len() {
        if p < pattern.len() && pattern[p] == name[n] {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            resume = n;
        } else if let Some(star_index) = star {
            p = star_index + 1;
            resume += 1;
            n = resume;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// 取参数 JSON 中指定点号路径的值。
fn value_at_path<'a>(value: &'a JsonValue, path: &str) -> Option<&'a JsonValue> {
    let mut current = value;
    for segment in path.split('.') {
        if segment.is_empty() {
            continue;
        }
        current = current.get(segment)?;
    }
    Some(current)
}

/// 判断单个参数条件是否满足。
fn condition_matches(condition: &PolicyCondition, arguments: &JsonValue) -> bool {
    let Some(value) = value_at_path(arguments, &condition.path) else {
        return false;
    };
    if let Some(expected) = &condition.equals {
        if value != expected {
            return false;
        }
    }
    if let Some(prefix) = &condition.prefix {
        match value.as_str() {
            Some(text) if text.starts_with(prefix) => {}
            _ => return false,
        }
    }
    true
}

/// 审批单状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalStatus {
    /// 待审批。
    Pending,
    /// 已批准。
    Approved,
    /// 已拒绝。
    Rejected,
}

impl ApprovalStatus {
    /// 稳定字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }
}

/// 一次工具调用的审批单。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalTicket {
    /// 审批单 ID。
    pub id: String,
    /// 所属运行。
    pub run_id: RunId,
    /// 所属会话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// 归属租户。
    pub tenant_id: TenantId,
    /// 工具名。
    pub tool_name: String,
    /// 调用参数。
    pub arguments: JsonValue,
    /// 命中的策略摘要。
    pub policy: String,
    /// 创建时间（RFC3339）。
    pub created_at: String,
    /// 当前状态。
    pub status: ApprovalStatus,
    /// 决策时间（RFC3339）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

/// 审批决策。
#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalDecision {
    /// 批准；可携带修改后的参数。
    Approve {
        /// 修改后的参数；`None` 表示沿用原参数。
        arguments: Option<JsonValue>,
    },
    /// 拒绝。
    Reject {
        /// 原因。
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(tool: &str, action: PolicyAction) -> PolicyRule {
        PolicyRule {
            tool: tool.to_owned(),
            action,
            arguments: Vec::new(),
            reason: None,
        }
    }

    #[test]
    fn glob_matches_wildcards() {
        assert!(tool_name_matches("*", "read_file"));
        assert!(tool_name_matches("read_*", "read_file"));
        assert!(tool_name_matches("*_file", "read_file"));
        assert!(tool_name_matches("r*e", "read_file"));
        assert!(!tool_name_matches("write_*", "read_file"));
        assert!(tool_name_matches("clock", "clock"));
        assert!(!tool_name_matches("clock", "clocks"));
    }

    #[test]
    fn first_matching_rule_wins() {
        let policy = ToolPolicy {
            rules: vec![
                rule("read_*", PolicyAction::Deny),
                rule("*", PolicyAction::Allow),
            ],
            default: PolicyAction::Approve,
        };
        assert_eq!(
            policy.evaluate("read_file", &JsonValue::Null),
            PolicyDecision::Deny {
                reason: String::new()
            }
        );
        assert_eq!(
            policy.evaluate("clock", &JsonValue::Null),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn default_action_applies_without_match() {
        let policy = ToolPolicy::default();
        assert_eq!(
            policy.evaluate("anything", &JsonValue::Null),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn argument_conditions_are_required() {
        let policy = ToolPolicy {
            rules: vec![PolicyRule {
                tool: "read_file".to_owned(),
                action: PolicyAction::Approve,
                arguments: vec![
                    PolicyCondition {
                        path: "path".to_owned(),
                        equals: None,
                        prefix: Some("/tmp".to_owned()),
                    },
                    PolicyCondition {
                        path: "meta.mode".to_owned(),
                        equals: Some(JsonValue::String("read".to_owned())),
                        prefix: None,
                    },
                ],
                reason: Some("sensitive read".to_owned()),
            }],
            default: PolicyAction::Allow,
        };

        let allowed = serde_json::json!({"path": "/tmp/a.txt", "meta": {"mode": "read"}});
        assert_eq!(
            policy.evaluate("read_file", &allowed),
            PolicyDecision::Approve {
                reason: "sensitive read".to_owned()
            }
        );

        let not_matched = serde_json::json!({"path": "/etc/passwd", "meta": {"mode": "read"}});
        assert_eq!(
            policy.evaluate("read_file", &not_matched),
            PolicyDecision::Allow
        );

        let missing = serde_json::json!({"path": "/tmp/a.txt"});
        assert_eq!(
            policy.evaluate("read_file", &missing),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn policy_round_trips_contract_json() {
        let raw = r#"{
            "rules": [
                {"tool": "read_*", "action": "approve", "arguments": [{"path": "path", "prefix": "/tmp"}], "reason": "confirm"}
            ],
            "default": "allow"
        }"#;
        let policy: ToolPolicy = serde_json::from_str(raw).expect("parse policy");
        assert_eq!(policy.rules.len(), 1);
        assert_eq!(policy.rules[0].action, PolicyAction::Approve);
        assert_eq!(policy.default, PolicyAction::Allow);

        let empty: ToolPolicy = serde_json::from_str("{}").expect("empty policy");
        assert_eq!(empty.default, PolicyAction::Allow);
    }
}
