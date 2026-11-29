use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use dsh_domain::{EventLog, Session, SessionRepository};
use dsh_types::{Error, ErrorCode, SessionEvent, SessionId, TenantId};

use crate::store::maintenance::{ArchivedEvent, CleanupReport, EventMaintenance, write_archive};

/// 进程内会话仓库，仅用于骨架与测试，不提供持久化。
#[derive(Debug, Default)]
pub struct InMemorySessionRepository {
    sessions: Mutex<HashMap<SessionId, Session>>,
}

impl InMemorySessionRepository {
    /// 当前是否没有任何会话。
    pub fn is_empty(&self) -> bool {
        self.sessions
            .lock()
            .is_ok_and(|sessions| sessions.is_empty())
    }
}

impl SessionRepository for InMemorySessionRepository {
    fn load(&self, id: &SessionId, tenant: &TenantId) -> Result<Option<Session>, Error> {
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "session store lock poisoned"))?;
        Ok(sessions
            .get(id)
            .filter(|session| session_tenant(session) == *tenant)
            .cloned())
    }

    fn save(&self, session: &Session) -> Result<(), Error> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "session store lock poisoned"))?;
        // 无租户上下文的历史调用归默认租户，保证与查询侧一致。
        let mut normalized = session.clone();
        normalized.tenant = Some(session_tenant(session));
        sessions.insert(session.id.clone(), normalized);
        Ok(())
    }

    fn list(&self, tenant: &TenantId, limit: usize) -> Result<Vec<Session>, Error> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "session store lock poisoned"))?
            .values()
            .filter(|session| session_tenant(session) == *tenant)
            .cloned()
            .collect::<Vec<_>>();
        // ISO-8601 文本字典序等于时间序，按更新时间倒序排列。
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        sessions.truncate(limit);
        Ok(sessions)
    }

    fn owner(&self, id: &SessionId) -> Result<Option<TenantId>, Error> {
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "session store lock poisoned"))?;
        Ok(sessions.get(id).map(session_tenant))
    }

    fn list_page(
        &self,
        tenant: &TenantId,
        from: Option<&str>,
        to: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Session>, Error> {
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "session store lock poisoned"))?;
        let mut matched: Vec<Session> = sessions
            .values()
            .filter(|session| session_tenant(session) == *tenant)
            .filter(|session| from.is_none_or(|from| session.updated_at.as_str() >= from))
            .filter(|session| to.is_none_or(|to| session.updated_at.as_str() <= to))
            .cloned()
            .collect();
        matched.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(matched.into_iter().skip(offset).take(limit).collect())
    }

    fn count(
        &self,
        tenant: &TenantId,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<usize, Error> {
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "session store lock poisoned"))?;
        Ok(sessions
            .values()
            .filter(|session| session_tenant(session) == *tenant)
            .filter(|session| from.is_none_or(|from| session.updated_at.as_str() >= from))
            .filter(|session| to.is_none_or(|to| session.updated_at.as_str() <= to))
            .count())
    }
}

/// 会话租户；缺失视为 `default`（0.2.2 遗留调用）。
fn session_tenant(session: &Session) -> TenantId {
    session
        .tenant
        .clone()
        .unwrap_or_else(|| TenantId::parse("default").expect("default tenant id is valid"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_session() {
        let repository = InMemorySessionRepository::default();
        let id = SessionId::parse("sess-1").expect("valid identifier");
        let tenant = TenantId::parse("default").expect("valid tenant");
        assert!(repository.load(&id, &tenant).expect("load").is_none());

        let mut session = Session::new(id.clone()).with_tenant(Some(tenant.clone()));
        session.title = Some("demo".to_owned());
        repository.save(&session).expect("save");

        assert_eq!(repository.load(&id, &tenant).expect("load"), Some(session));
        assert!(!repository.is_empty());
    }
}

/// 进程内会话事件日志，用于测试与 `DSH_STORE=memory` 回滚通道。
///
/// 与 [`InMemoryRunEventLog`] 区分：后者是单次运行的 SSE 事件广播，
/// 本类型对应领域端口 [`EventLog`]，即跨会话可回放的溯源日志。
#[derive(Debug, Default)]
pub struct InMemorySessionEventLog {
    events: Mutex<Vec<(TenantId, SessionEvent)>>,
}

impl InMemorySessionEventLog {
    /// 当前事件总数。
    pub fn len(&self) -> usize {
        self.events.lock().map(|events| events.len()).unwrap_or(0)
    }

    /// 是否没有任何事件。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl EventLog for InMemorySessionEventLog {
    fn append(&self, event: SessionEvent, tenant: &TenantId) -> Result<SessionEvent, Error> {
        let mut events = self
            .events
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "event log lock poisoned"))?;
        let seq = events
            .iter()
            .filter(|(stored_tenant, stored)| {
                *stored_tenant == *tenant && stored.session_id == event.session_id
            })
            .map(|(_, stored)| stored.seq)
            .max()
            .unwrap_or(0)
            + 1;
        let stored = SessionEvent {
            event_id: format!("evt-{seq}"),
            seq,
            ..event
        };
        events.push((tenant.clone(), stored.clone()));
        Ok(stored)
    }

    fn append_many(
        &self,
        events: Vec<SessionEvent>,
        tenant: &TenantId,
    ) -> Result<Vec<SessionEvent>, Error> {
        let mut stored_events = self
            .events
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "event log lock poisoned"))?;
        let mut stored = Vec::with_capacity(events.len());
        let mut cursors: HashMap<String, u64> = HashMap::new();
        for event in events {
            let key = format!("{tenant}|{}", event.session_id);
            let seq = match cursors.get(&key) {
                Some(previous) => previous + 1,
                None => {
                    stored_events
                        .iter()
                        .filter(|(stored_tenant, stored)| {
                            *stored_tenant == *tenant && stored.session_id == event.session_id
                        })
                        .map(|(_, stored)| stored.seq)
                        .max()
                        .unwrap_or(0)
                        + 1
                }
            };
            cursors.insert(key, seq);
            let assigned = SessionEvent {
                event_id: format!("evt-{seq}"),
                seq,
                ..event
            };
            stored.push(assigned);
        }
        stored_events.extend(stored.iter().cloned().map(|event| (tenant.clone(), event)));
        Ok(stored)
    }

    fn list_after(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        tenant: &TenantId,
    ) -> Result<Vec<SessionEvent>, Error> {
        let events = self
            .events
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "event log lock poisoned"))?;
        Ok(events
            .iter()
            .filter(|(stored_tenant, stored)| {
                *stored_tenant == *tenant
                    && stored.session_id == *session_id
                    && stored.seq > after_seq
            })
            .map(|(_, stored)| stored.clone())
            .take(limit)
            .collect())
    }

    fn last_seq(&self, session_id: &SessionId, tenant: &TenantId) -> Result<u64, Error> {
        let events = self
            .events
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "event log lock poisoned"))?;
        Ok(events
            .iter()
            .filter(|(stored_tenant, stored)| {
                *stored_tenant == *tenant && stored.session_id == *session_id
            })
            .map(|(_, stored)| stored.seq)
            .max()
            .unwrap_or(0))
    }
}

impl EventMaintenance for InMemorySessionEventLog {
    fn archive_and_cleanup(
        &self,
        cutoff: &str,
        archive_dir: Option<&Path>,
    ) -> Result<CleanupReport, Error> {
        let mut events = self
            .events
            .lock()
            .map_err(|_| Error::new(ErrorCode::Internal, "event log lock poisoned"))?;
        // 内存后端没有会话在途信息，按时间戳裁剪；SQLite 后端额外校验 active_run。
        let archived_events: Vec<ArchivedEvent> = events
            .iter()
            .filter(|(_, event)| event.timestamp.as_str() < cutoff)
            .map(|(tenant, event)| ArchivedEvent {
                event_id: event.event_id.clone(),
                tenant: tenant.clone(),
                session_id: event.session_id.as_str().to_owned(),
                seq: event.seq,
                event_type: event.event_type.clone(),
                timestamp: event.timestamp.clone(),
                payload: event.payload.clone(),
            })
            .collect();
        let files = match archive_dir {
            Some(dir) if !archived_events.is_empty() => write_archive(dir, &archived_events)?,
            _ => 0,
        };
        let matched = archived_events.len();
        events.retain(|(_, event)| event.timestamp.as_str() >= cutoff);
        Ok(CleanupReport {
            matched,
            archived: if archive_dir.is_some() { matched } else { 0 },
            deleted: matched,
            files,
        })
    }
}

/// 进程内运行事件日志，可按运行导出 NDJSON。
#[derive(Debug, Default)]
pub struct InMemoryRunEventLog {
    events: Mutex<HashMap<dsh_types::RunId, Vec<dsh_domain::RunEvent>>>,
}

impl InMemoryRunEventLog {
    /// 追加事件。
    pub fn append(&self, run_id: &dsh_types::RunId, event: dsh_domain::RunEvent) {
        if let Ok(mut events) = self.events.lock() {
            events.entry(run_id.clone()).or_default().push(event);
        }
    }

    /// 返回某运行的事件。
    pub fn events(&self, run_id: &dsh_types::RunId) -> Vec<dsh_domain::RunEvent> {
        self.events
            .lock()
            .ok()
            .and_then(|events| events.get(run_id).cloned())
            .unwrap_or_default()
    }

    /// 导出事件名序列，供契约回放比对（不含 seq）。
    pub fn event_names(&self, run_id: &dsh_types::RunId) -> Vec<&'static str> {
        self.events
            .lock()
            .ok()
            .and_then(|events| {
                events.get(run_id).map(|events| {
                    events
                        .iter()
                        .map(|event| match event {
                            dsh_domain::RunEvent::Started { .. } => "meta",
                            dsh_domain::RunEvent::Chunk { .. } => "chunk",
                            dsh_domain::RunEvent::ToolCall { .. } => "tool_call",
                            dsh_domain::RunEvent::ApprovalRequired { .. } => "approval",
                            dsh_domain::RunEvent::QuestionAsked { .. } => "question",
                            dsh_domain::RunEvent::PluginToolCall { .. } => "plugin_tool_call",
                            dsh_domain::RunEvent::Done { .. } => "done",
                            dsh_domain::RunEvent::Error { .. } => "error",
                        })
                        .collect()
                })
            })
            .unwrap_or_default()
    }
}
