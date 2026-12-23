//! 插件系统提示词集合：收集宿主推送的 `prompts/register` 段落，
//! 按 `order` 升序（注册序为 tiebreak）拼接，并做单段/总量截断。

use std::sync::Mutex;

use dsh_domain::PromptSource;
use dsh_types::PluginId;

/// 单段提示词最大字节数（32 KiB）。
pub const MAX_SEGMENT_BYTES: usize = 32 * 1024;
/// 合并后总提示词最大字节数（128 KiB）。
pub const MAX_TOTAL_BYTES: usize = 128 * 1024;

/// 进度更新段落名称，对齐上游 dsh-progress-updates（`behavior:progress-updates`）。
pub const PROGRESS_UPDATES_SECTION: &str = "behavior:progress-updates";
/// 进度更新段落排序键：位于人设（order 0）之后。
pub const PROGRESS_UPDATES_ORDER: i64 = 1;
/// 进度更新模型指引固定文本。
pub const PROGRESS_UPDATES_TEXT: &str = "Send the user a 1–2 sentence update before starting and at natural checkpoints so they can follow along. Say what you just found or finished, and what you're doing next.";

/// 返回 `text` 中不超过 `max` 的最大字符边界。
///
/// MSRV 1.85 尚无 `str::floor_char_boundary`（稳定于 1.91），
/// 这里用 `char_indices` 手动计算，保证 1.85 工具链可用。
fn floor_char_boundary(text: &str, max: usize) -> usize {
    if max >= text.len() {
        return text.len();
    }
    let mut boundary = 0;
    for (idx, _) in text.char_indices() {
        if idx <= max {
            boundary = idx;
        } else {
            break;
        }
    }
    boundary
}

/// 一条提示词段落。
#[derive(Debug, Clone)]
pub struct PromptSegment {
    /// 来源插件；宿主全局段落为 `None`。
    pub plugin_id: Option<PluginId>,
    /// 段落名。
    pub name: String,
    /// 排序键，升序。
    pub order: i64,
    /// 段落文本（已截断到 [`MAX_SEGMENT_BYTES`]）。
    pub text: String,
    /// 注册序号，用于 `order` 相同时的稳定 tiebreak。
    seq: u64,
}

/// 提示词段落集合。
#[derive(Default)]
pub struct PromptSet {
    segments: Mutex<Vec<PromptSegment>>,
    next_seq: Mutex<u64>,
}

impl PromptSet {
    /// 新建空集合。
    pub fn new() -> Self {
        Self::default()
    }

    /// 新建集合并注册内置段落（`behavior:progress-updates`，宿主全局、order 1）。
    pub fn with_builtin_defaults() -> Self {
        let set = Self::new();
        set.register(
            None,
            PROGRESS_UPDATES_SECTION.to_owned(),
            PROGRESS_UPDATES_ORDER,
            PROGRESS_UPDATES_TEXT.to_owned(),
        );
        set
    }

    /// 移除指定名称的段落（含内置与插件段落），返回移除数量。
    pub fn remove_section(&self, name: &str) -> usize {
        let mut segments = self.segments.lock().expect("segments");
        let before = segments.len();
        segments.retain(|segment| segment.name != name);
        before - segments.len()
    }

    /// 注册一段提示词；超长则按字符边界截断并记 warn。
    pub fn register(&self, plugin_id: Option<PluginId>, name: String, order: i64, text: String) {
        let mut text = text;
        if text.len() > MAX_SEGMENT_BYTES {
            tracing::warn!(
                target: "dsh_plugin_host",
                name = %name,
                len = text.len(),
                limit = MAX_SEGMENT_BYTES,
                "truncating overlong prompt segment"
            );
            let boundary = floor_char_boundary(&text, MAX_SEGMENT_BYTES);
            text.truncate(boundary);
        }
        let seq = {
            let mut counter = self.next_seq.lock().expect("seq");
            let value = *counter;
            *counter += 1;
            value
        };
        self.segments.lock().expect("segments").push(PromptSegment {
            plugin_id,
            name,
            order,
            text,
            seq,
        });
    }

    /// 移除某插件贡献的所有段落（插件停用时调用）。
    pub fn remove_plugin(&self, plugin_id: &PluginId) {
        self.segments
            .lock()
            .expect("segments")
            .retain(|segment| segment.plugin_id.as_ref() != Some(plugin_id));
    }

    /// 当前段落数。
    pub fn len(&self) -> usize {
        self.segments.lock().expect("segments").len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.segments.lock().expect("segments").is_empty()
    }

    /// 合并所有段落：按 `(order, seq)` 升序，段间空行分隔；
    /// 总量超 [`MAX_TOTAL_BYTES`] 则按字符边界截断。无段落返回 `None`。
    pub fn merge(&self) -> Option<String> {
        let mut segments = self.segments.lock().expect("segments").clone();
        if segments.is_empty() {
            return None;
        }
        segments.sort_by_key(|segment| (segment.order, segment.seq));
        let mut output = String::new();
        for (index, segment) in segments.iter().enumerate() {
            if index > 0 {
                output.push_str("\n\n");
            }
            output.push_str(&segment.text);
        }
        if output.len() > MAX_TOTAL_BYTES {
            tracing::warn!(
                target: "dsh_plugin_host",
                len = output.len(),
                limit = MAX_TOTAL_BYTES,
                "truncating merged plugin prompt"
            );
            let boundary = floor_char_boundary(&output, MAX_TOTAL_BYTES);
            output.truncate(boundary);
        }
        Some(output)
    }
}

impl PromptSource for PromptSet {
    fn system_prompt(&self) -> Option<String> {
        self.merge()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> PluginId {
        PluginId::parse("p1").expect("id")
    }

    #[test]
    fn empty_set_yields_none() {
        let set = PromptSet::new();
        assert!(set.merge().is_none());
        assert!(set.system_prompt().is_none());
    }

    #[test]
    fn builtin_defaults_include_progress_updates_after_persona() {
        let set = PromptSet::with_builtin_defaults();
        set.register(Some(id()), "deployment:persona".into(), 0, "PERSONA".into());
        let merged = set.merge().expect("merged");
        let persona_pos = merged.find("PERSONA").expect("persona");
        let updates_pos = merged
            .find(PROGRESS_UPDATES_TEXT)
            .expect("progress updates");
        assert!(updates_pos > persona_pos);
    }

    #[test]
    fn remove_section_drops_builtin_prompt() {
        let set = PromptSet::with_builtin_defaults();
        assert_eq!(set.remove_section(PROGRESS_UPDATES_SECTION), 1);
        assert!(set.merge().is_none());
        assert_eq!(set.remove_section(PROGRESS_UPDATES_SECTION), 0);
    }

    #[test]
    fn orders_by_order_then_registration_seq() {
        let set = PromptSet::new();
        set.register(Some(id()), "b".into(), 10, "B".into());
        set.register(Some(id()), "a".into(), 0, "A".into());
        set.register(Some(id()), "c".into(), 0, "C".into());
        let merged = set.merge().expect("merged");
        assert_eq!(merged, "A\n\nC\n\nB");
    }

    #[test]
    fn long_segment_is_truncated_at_char_boundary() {
        let set = PromptSet::new();
        let text = "好".repeat(MAX_SEGMENT_BYTES); // 每个字 3 字节，必然非边界
        set.register(Some(id()), "long".into(), 0, text);
        let merged = set.merge().expect("merged");
        assert!(merged.len() <= MAX_SEGMENT_BYTES);
        assert_eq!(merged.len() % 3, 0); // 每个「好」3 字节，截断须落在字符边界
        assert!(merged.starts_with("好"));
    }

    #[test]
    fn total_exceeding_limit_is_truncated() {
        let set = PromptSet::new();
        // 每段接近上限，多段累加超过 128KiB。
        for i in 0..5 {
            set.register(
                Some(id()),
                format!("s{i}"),
                0,
                "x".repeat(MAX_SEGMENT_BYTES),
            );
        }
        let merged = set.merge().expect("merged");
        assert!(merged.len() <= MAX_TOTAL_BYTES);
    }

    #[test]
    fn remove_plugin_drops_its_segments() {
        let set = PromptSet::new();
        set.register(Some(id()), "a".into(), 0, "A".into());
        let other = PluginId::parse("p2").expect("id");
        set.register(Some(other), "b".into(), 0, "B".into());
        set.remove_plugin(&id());
        let merged = set.merge().expect("merged");
        assert_eq!(merged, "B");
    }
}
