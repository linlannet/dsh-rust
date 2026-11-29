use std::sync::Arc;

use dsh_domain::{ChatMessage, Role, Session, SessionRepository};
use dsh_types::{ContentBlock, Error, ErrorCode, RunId, SessionId, TenantId, now_rfc3339};
use rusqlite::{OptionalExtension, params};

use super::SqliteStore;

/// 基于 SQLite 的会话仓库。
///
/// 保存语义为「整会话覆盖」：会话行 upsert，消息行先删后插，保证与内存实现一致。
#[derive(Debug)]
pub struct SqliteSessionRepository {
    store: Arc<SqliteStore>,
}

impl SqliteSessionRepository {
    /// 使用共享连接句柄构造。
    pub fn new(store: Arc<SqliteStore>) -> Self {
        Self { store }
    }
}

impl SessionRepository for SqliteSessionRepository {
    fn load(&self, id: &SessionId, tenant: &TenantId) -> Result<Option<Session>, Error> {
        // 闭包内只做 rusqlite 操作（返回 rusqlite::Result）；Error 解码放到闭包外。
        let raw = self.store.with_connection(|connection| {
            let head = connection
                .prepare(
                    "SELECT title, active_run_id, tenant, created_at, updated_at \
                     FROM session WHERE id = ?1 AND COALESCE(tenant, 'default') = ?2",
                )?
                .query_row(params![id.as_str(), tenant.as_str()], |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })
                .optional()?;
            let Some((title, active_run_id, tenant, created_at, updated_at)) = head else {
                return Ok(None);
            };
            let messages = connection
                .prepare(
                    "SELECT role, content FROM session_message WHERE session_id = ?1 ORDER BY ordinal",
                )?
                .query_map([id.as_str()], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Some((
                title,
                active_run_id,
                tenant,
                created_at,
                updated_at,
                messages,
            )))
        })?;

        let Some((title, active_run_id, tenant_raw, created_at, updated_at, raw_messages)) = raw
        else {
            return Ok(None);
        };

        let messages = raw_messages
            .iter()
            .map(|(role, content)| decode_message(role, content))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(Session {
            id: id.clone(),
            title,
            messages,
            active_run: parse_active_run(active_run_id)?,
            created_at,
            updated_at,
            tenant: parse_tenant(tenant_raw)?,
        }))
    }

    fn save(&self, session: &Session) -> Result<(), Error> {
        let encoded = session
            .messages
            .iter()
            .map(|message| {
                let content = serde_json::to_string(&message.content).map_err(|error| {
                    Error::new(ErrorCode::Internal, format!("消息内容序列化失败: {error}"))
                })?;
                Ok((encode_role(message.role), content))
            })
            .collect::<Result<Vec<_>, Error>>()?;

        let timestamp = now_rfc3339();
        let active_run = session.active_run.as_ref().map(|id| id.as_str().to_owned());
        // 无租户上下文的历史调用归默认租户，与查询侧 COALESCE 保持一致。
        let tenant = session
            .tenant
            .clone()
            .unwrap_or_else(|| TenantId::parse("default").expect("default tenant id is valid"))
            .as_str()
            .to_owned();
        let session_id = session.id.as_str().to_owned();

        self.store.with_connection(|connection| {
            let transaction = connection.unchecked_transaction()?;
            // created_at 与 tenant 在首次写入后不再变更；updated_at 每次保存刷新。
            transaction.execute(
                "INSERT INTO session (id, title, active_run_id, tenant, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                     title = excluded.title,
                     active_run_id = excluded.active_run_id,
                     updated_at = excluded.updated_at",
                params![session_id, session.title, active_run, tenant, timestamp],
            )?;
            transaction.execute(
                "DELETE FROM session_message WHERE session_id = ?1",
                params![session_id],
            )?;
            {
                let mut statement = transaction.prepare(
                    "INSERT INTO session_message
                        (session_id, ordinal, message_id, role, content, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                for (index, (role, content)) in encoded.iter().enumerate() {
                    let ordinal = (index + 1) as i64;
                    statement.execute(params![
                        session_id,
                        ordinal,
                        format!("{session_id}-msg-{ordinal}"),
                        role,
                        content,
                        timestamp
                    ])?;
                }
            }
            transaction.commit()
        })
    }

    fn list(&self, tenant: &TenantId, limit: usize) -> Result<Vec<Session>, Error> {
        let tenant_value = tenant.as_str().to_owned();
        let limit = limit as i64;
        // 闭包内只做 rusqlite 操作：先取会话头（含租户过滤与排序），再取每个会话的原始消息行。
        let raw = self.store.with_connection(|connection| {
            let mut heads = connection.prepare(
                "SELECT id, title, active_run_id, tenant, created_at, updated_at
                 FROM session
                 WHERE COALESCE(tenant, 'default') = ?1
                 ORDER BY updated_at DESC
                 LIMIT ?2",
            )?;
            let rows = heads
                .query_map(params![tenant_value, limit], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut message_statement = connection.prepare(
                "SELECT role, content FROM session_message WHERE session_id = ?1 ORDER BY ordinal",
            )?;
            let mut out = Vec::with_capacity(rows.len());
            for (id_raw, title, active_run_raw, tenant_raw, created_at, updated_at) in rows {
                let messages = message_statement
                    .query_map([id_raw.as_str()], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                out.push((
                    id_raw,
                    title,
                    active_run_raw,
                    tenant_raw,
                    created_at,
                    updated_at,
                    messages,
                ));
            }
            Ok(out)
        })?;

        // 闭包外做 Error 解码：解析 id、消息、active_run 与 tenant。
        raw.into_iter()
            .map(
                |(
                    id_raw,
                    title,
                    active_run_raw,
                    tenant_raw,
                    created_at,
                    updated_at,
                    raw_messages,
                )| {
                    let session_id = SessionId::parse(id_raw).map_err(|error| {
                        Error::new(
                            ErrorCode::StorageUnavailable,
                            format!("会话 id 非法: {error}"),
                        )
                    })?;
                    let messages = raw_messages
                        .iter()
                        .map(|(role, content)| decode_message(role, content))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(Session {
                        id: session_id,
                        title,
                        messages,
                        active_run: parse_active_run(active_run_raw)?,
                        created_at,
                        updated_at,
                        tenant: parse_tenant(tenant_raw)?,
                    })
                },
            )
            .collect()
    }

    fn owner(&self, id: &SessionId) -> Result<Option<TenantId>, Error> {
        let raw: Option<Option<String>> = self.store.with_connection(|connection| {
            connection
                .query_row(
                    "SELECT tenant FROM session WHERE id = ?1",
                    [id.as_str()],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()
        })?;
        match raw {
            None => Ok(None),
            Some(value) => Ok(Some(parse_tenant(value)?.unwrap_or_else(|| {
                TenantId::parse("default").expect("default tenant id is valid")
            }))),
        }
    }

    fn list_page(
        &self,
        tenant: &TenantId,
        from: Option<&str>,
        to: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Session>, Error> {
        let tenant_value = tenant.as_str().to_owned();
        let from_value = from.map(str::to_owned);
        let to_value = to.map(str::to_owned);
        let raw = self.store.with_connection(|connection| {
            let mut heads = connection.prepare(
                "SELECT id, title, active_run_id, tenant, created_at, updated_at
                 FROM session
                 WHERE COALESCE(tenant, 'default') = ?1
                   AND (?2 IS NULL OR updated_at >= ?2)
                   AND (?3 IS NULL OR updated_at <= ?3)
                 ORDER BY updated_at DESC
                 LIMIT ?4 OFFSET ?5",
            )?;
            let rows = heads
                .query_map(
                    params![
                        tenant_value,
                        from_value,
                        to_value,
                        limit as i64,
                        offset as i64
                    ],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, Option<String>>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, String>(5)?,
                        ))
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut message_statement = connection.prepare(
                "SELECT role, content FROM session_message WHERE session_id = ?1 ORDER BY ordinal",
            )?;
            let mut out = Vec::with_capacity(rows.len());
            for (id_raw, title, active_run_raw, tenant_raw, created_at, updated_at) in rows {
                let messages = message_statement
                    .query_map([id_raw.as_str()], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                out.push((
                    id_raw,
                    title,
                    active_run_raw,
                    tenant_raw,
                    created_at,
                    updated_at,
                    messages,
                ));
            }
            Ok(out)
        })?;

        raw.into_iter()
            .map(
                |(
                    id_raw,
                    title,
                    active_run_raw,
                    tenant_raw,
                    created_at,
                    updated_at,
                    raw_messages,
                )| {
                    let session_id = SessionId::parse(id_raw).map_err(|error| {
                        Error::new(
                            ErrorCode::StorageUnavailable,
                            format!("会话 id 非法: {error}"),
                        )
                    })?;
                    let messages = raw_messages
                        .iter()
                        .map(|(role, content)| decode_message(role, content))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(Session {
                        id: session_id,
                        title,
                        messages,
                        active_run: parse_active_run(active_run_raw)?,
                        created_at,
                        updated_at,
                        tenant: parse_tenant(tenant_raw)?,
                    })
                },
            )
            .collect()
    }

    fn count(
        &self,
        tenant: &TenantId,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<usize, Error> {
        let tenant_value = tenant.as_str().to_owned();
        let from_value = from.map(str::to_owned);
        let to_value = to.map(str::to_owned);
        let count: i64 = self.store.with_connection(|connection| {
            connection.query_row(
                "SELECT COUNT(*) FROM session
                 WHERE COALESCE(tenant, 'default') = ?1
                   AND (?2 IS NULL OR updated_at >= ?2)
                   AND (?3 IS NULL OR updated_at <= ?3)",
                params![tenant_value, from_value, to_value],
                |row| row.get(0),
            )
        })?;
        Ok(count as usize)
    }
}

/// 解析可选的 `active_run_id` 列。
fn parse_active_run(value: Option<String>) -> Result<Option<RunId>, Error> {
    match value {
        Some(value) => Ok(Some(RunId::parse(value).map_err(|error| {
            Error::new(
                ErrorCode::StorageUnavailable,
                format!("会话 active_run_id 非法: {error}"),
            )
        })?)),
        None => Ok(None),
    }
}

/// 解析可选的 `tenant` 列。
fn parse_tenant(value: Option<String>) -> Result<Option<TenantId>, Error> {
    match value {
        Some(value) => Ok(Some(TenantId::parse(value).map_err(|error| {
            Error::new(
                ErrorCode::StorageUnavailable,
                format!("会话 tenant 非法: {error}"),
            )
        })?)),
        None => Ok(None),
    }
}

fn encode_role(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn decode_message(role: &str, content: &str) -> Result<ChatMessage, Error> {
    let role = match role {
        "system" => Role::System,
        "user" => Role::User,
        "assistant" => Role::Assistant,
        "tool" => Role::Tool,
        unknown => {
            return Err(Error::new(
                ErrorCode::StorageUnavailable,
                format!("未知消息角色: {unknown}"),
            ));
        }
    };
    let content: Vec<ContentBlock> = serde_json::from_str(content).map_err(|error| {
        Error::new(
            ErrorCode::StorageUnavailable,
            format!("消息内容解析失败: {error}"),
        )
    })?;
    Ok(ChatMessage { role, content })
}
