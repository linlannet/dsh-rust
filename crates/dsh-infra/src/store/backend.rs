//! 可插拔存储后端（P12）。
//!
//! `DSH_STORE` 从注册表选择后端；内置 `sqlite`（默认，落盘）与 `memory`（进程内）。
//! 新后端只需实现 [`StorageBackend`] 并注册，运行期与 HTTP/case 层无需改动。
//!
//! 分层：本模块只做「后端装配」，返回 `dsh-domain` 的端口 trait 对象，
//! 不把具体存储类型泄漏到上层。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use dsh_domain::{EventLog, SessionRepository};
use dsh_types::{Error, ErrorCode};

use super::maintenance::EventMaintenance;
use super::{SqliteEventLog, SqliteSessionRepository, SqliteStore};
use crate::memory::{InMemorySessionEventLog, InMemorySessionRepository};

/// 后端装配结果。
pub struct StorageParts {
    /// 会话仓库。
    pub sessions: Arc<dyn SessionRepository>,
    /// 会话事件日志。
    pub events: Arc<dyn EventLog>,
    /// 可选的事件治理能力。
    pub maintenance: Option<Arc<dyn EventMaintenance>>,
}

/// 存储后端抽象。
pub trait StorageBackend: Send + Sync {
    /// 注册名（`DSH_STORE` 取值）。
    fn name(&self) -> &'static str;

    /// 打开后端并装配端口。
    fn open(&self) -> Result<StorageParts, Error>;
}

/// 内置后端名，供配置校验与错误提示。
pub fn builtin_storage_names() -> &'static [&'static str] {
    &["sqlite", "memory"]
}

/// SQLite 后端（单文件）。
#[derive(Debug, Clone)]
pub struct SqliteBackend {
    /// 数据库文件路径。
    pub path: PathBuf,
}

impl SqliteBackend {
    /// 使用指定数据库路径构造。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

impl StorageBackend for SqliteBackend {
    fn name(&self) -> &'static str {
        "sqlite"
    }

    fn open(&self) -> Result<StorageParts, Error> {
        let store = Arc::new(SqliteStore::open(&self.path)?);
        let log = Arc::new(SqliteEventLog::new(Arc::clone(&store)));
        Ok(StorageParts {
            sessions: Arc::new(SqliteSessionRepository::new(store)),
            events: log.clone(),
            maintenance: Some(log),
        })
    }
}

/// 进程内后端（不持久化，用于测试与回滚）。
#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryBackend;

impl StorageBackend for MemoryBackend {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn open(&self) -> Result<StorageParts, Error> {
        let log = Arc::new(InMemorySessionEventLog::default());
        Ok(StorageParts {
            sessions: Arc::new(InMemorySessionRepository::default()),
            events: log.clone(),
            maintenance: Some(log),
        })
    }
}

/// 存储后端注册表。
#[derive(Default)]
pub struct StorageRegistry {
    backends: BTreeMap<String, Arc<dyn StorageBackend>>,
}

impl StorageRegistry {
    /// 注册一个后端；同名覆盖。
    pub fn register(&mut self, backend: Arc<dyn StorageBackend>) {
        self.backends.insert(backend.name().to_owned(), backend);
    }

    /// 已注册的名称（字典序）。
    pub fn names(&self) -> Vec<String> {
        self.backends.keys().cloned().collect()
    }

    /// 按名称打开后端；未知名称返回带可选值的错误。
    pub fn open(&self, name: &str) -> Result<StorageParts, Error> {
        match self.backends.get(name) {
            Some(backend) => backend.open(),
            None => Err(Error::new(
                ErrorCode::InvalidRequest,
                format!(
                    "unsupported DSH_STORE: {name} (available: {})",
                    self.names().join(", ")
                ),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dsh_domain::Session;
    use dsh_types::{SessionEvent, SessionId, TenantId, event_type};

    use super::*;

    fn tenant() -> TenantId {
        TenantId::parse("default").expect("tenant")
    }

    /// 对任意后端执行同一组读写断言，验证 sqlite ↔ memory 功能等价。
    fn exercise(parts: StorageParts) {
        let id = SessionId::parse("sess-backend").expect("session id");
        let session = Session::new(id.clone()).with_tenant(Some(tenant()));
        parts.sessions.save(&session).expect("save");
        assert!(
            parts.sessions.load(&id, &tenant()).expect("load").is_some(),
            "{}: 保存后可读",
            "backend"
        );

        let stored = parts
            .events
            .append(
                SessionEvent::pending(id.clone(), event_type::RUN_STARTED, "2026-01-01T00:00:00Z"),
                &tenant(),
            )
            .expect("append");
        assert_eq!(stored.seq, 1);
        assert_eq!(
            parts
                .events
                .list_after(&id, 0, 10, &tenant())
                .expect("list")
                .len(),
            1
        );
        assert_eq!(parts.events.last_seq(&id, &tenant()).expect("seq"), 1);
        assert!(parts.maintenance.is_some(), "内置后端应提供事件治理能力");
    }

    #[test]
    fn memory_backend_is_equivalent() {
        exercise(MemoryBackend.open().expect("open memory"));
    }

    #[test]
    fn sqlite_backend_is_equivalent() {
        let path = std::env::temp_dir().join(format!(
            "dsh-backend-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        exercise(SqliteBackend::new(&path).open().expect("open sqlite"));
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    #[test]
    fn registry_reports_unknown_backend() {
        let mut registry = StorageRegistry::default();
        registry.register(Arc::new(MemoryBackend));
        assert_eq!(registry.names(), vec!["memory".to_owned()]);
        let error = match registry.open("postgres") {
            Ok(_) => panic!("unknown backend must fail"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::InvalidRequest);
        assert!(error.message().contains("available"));
    }
}
