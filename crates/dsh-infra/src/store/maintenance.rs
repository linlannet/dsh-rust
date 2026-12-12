//! 事件治理（P11）：按时间归档并清理已结束会话的历史事件。
//!
//! 策略：
//! - 只处理 `timestamp < cutoff` 且会话没有在途 run（`session.active_run_id IS NULL`）的事件；
//! - 归档为 `<archive-dir>/<tenant>/<YYYY-MM-DD>.jsonl`（追加写），再删除；
//! - 删除前二次校验在途状态，避免「扫描后 run 才开始」竞态导致在途事件被删。

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dsh_types::{Error, ErrorCode, TenantId};

/// 一条待归档事件（与存储后端解耦）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedEvent {
    /// 事件 ID。
    pub event_id: String,
    /// 归属租户。
    pub tenant: TenantId,
    /// 会话 ID。
    pub session_id: String,
    /// 会话内序号。
    pub seq: u64,
    /// 事件类型。
    pub event_type: String,
    /// 事件时间（RFC3339）。
    pub timestamp: String,
    /// 事件载荷（已解析为 JSON 值）。
    pub payload: serde_json::Value,
}

/// 治理结果统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupReport {
    /// 命中策略的事件数。
    pub matched: usize,
    /// 成功归档的事件数（未配置归档目录时为 0）。
    pub archived: usize,
    /// 成功删除的事件数。
    pub deleted: usize,
    /// 归档落盘文件数。
    pub files: usize,
}

/// 事件治理能力，由具体存储后端实现（SQLite / 内存）。
pub trait EventMaintenance: Send + Sync {
    /// 归档并清理早于 `cutoff` 的已结束会话事件。
    ///
    /// `archive_dir` 为 `None` 时只删除不归档。
    fn archive_and_cleanup(
        &self,
        cutoff: &str,
        archive_dir: Option<&Path>,
    ) -> Result<CleanupReport, Error>;
}

/// 计算 `days` 天前的 RFC3339 时间戳（UTC 秒级）。
///
/// `days = 0` 返回当前时间，调用方需自行判断是否启用。
pub fn cutoff_rfc3339(days: u64) -> String {
    let seconds = days.saturating_mul(86_400);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let cutoff = UNIX_EPOCH + Duration::from_secs(now.saturating_sub(seconds));
    dsh_types::format_rfc3339(cutoff)
}

/// 将事件按 `tenant/日期` 分组追加写入 JSONL 文件，返回写入文件数。
pub fn write_archive(root: &Path, events: &[ArchivedEvent]) -> Result<usize, Error> {
    use std::collections::BTreeMap;
    use std::io::Write;

    let mut groups: BTreeMap<(String, String), Vec<&ArchivedEvent>> = BTreeMap::new();
    for event in events {
        // timestamp 固定 `YYYY-MM-DDTHH:MM:SSZ`，前 10 字符即日期。
        let day = event
            .timestamp
            .get(..10)
            .filter(|value| value.len() == 10)
            .unwrap_or("unknown")
            .to_owned();
        groups
            .entry((event.tenant.as_str().to_owned(), day))
            .or_default()
            .push(event);
    }

    let mut files = 0;
    for ((tenant, day), group) in groups {
        let dir = root.join(&tenant);
        std::fs::create_dir_all(&dir).map_err(|error| {
            Error::new(
                ErrorCode::Internal,
                format!("创建归档目录失败 {}：{error}", dir.display()),
            )
        })?;
        let path = dir.join(format!("{day}.jsonl"));
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| {
                Error::new(
                    ErrorCode::Internal,
                    format!("打开归档文件失败 {}：{error}", path.display()),
                )
            })?;
        for event in group {
            let record = serde_json::json!({
                "eventId": event.event_id,
                "tenant": event.tenant.as_str(),
                "sessionId": event.session_id,
                "seq": event.seq,
                "type": event.event_type,
                "timestamp": event.timestamp,
                "payload": event.payload,
            });
            writeln!(file, "{record}").map_err(|error| {
                Error::new(
                    ErrorCode::Internal,
                    format!("写入归档文件失败 {}：{error}", path.display()),
                )
            })?;
        }
        files += 1;
    }
    Ok(files)
}

/// 归档目录默认值：`<data-dir>/archive`。
pub fn default_archive_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("archive")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutoff_zero_is_now() {
        let cutoff = cutoff_rfc3339(0);
        assert_eq!(cutoff.len(), 20);
        assert!(cutoff.ends_with('Z'));
    }

    #[test]
    fn cutoff_days_ago_is_earlier() {
        let now = cutoff_rfc3339(0);
        let past = cutoff_rfc3339(30);
        assert!(past < now, "{past} < {now}");
    }

    #[test]
    fn writes_grouped_jsonl() {
        let root = std::env::temp_dir().join(format!(
            "dsh-archive-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        let tenant = TenantId::parse("tenant-a").expect("tenant");
        let events = vec![ArchivedEvent {
            event_id: "e1".to_owned(),
            tenant: tenant.clone(),
            session_id: "s1".to_owned(),
            seq: 1,
            event_type: "run.started".to_owned(),
            timestamp: "2026-01-02T03:04:05Z".to_owned(),
            payload: serde_json::json!({"a": 1}),
        }];
        let files = write_archive(&root, &events).expect("archive");
        assert_eq!(files, 1);
        let path = root.join("tenant-a").join("2026-01-02.jsonl");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("\"eventId\":\"e1\""));
        assert!(text.ends_with('\n'));
        let _ = std::fs::remove_dir_all(&root);
    }
}
