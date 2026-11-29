//! 系统提示词来源端口。
//!
//! `dsh-case` 构造模型请求时通过该端口取合并后的系统提示词文本，
//! 作为首条 system 消息注入；实现由 `dsh-plugin-host` 的 `PromptSet` 提供，
//! 运行时装配，默认无注入。

/// 系统提示词来源。
pub trait PromptSource: Send + Sync {
    /// 返回合并后的系统提示词文本；无段落时返回 `None`。
    fn system_prompt(&self) -> Option<String>;
}
