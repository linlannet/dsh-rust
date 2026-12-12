use dsh_types::{Error, now_rfc3339};
use rusqlite::Connection;

use super::map_sqlite_error;

/// 基线迁移脚本。与 `contracts/v1/persistence/migrations/0001-baseline.md` 配套，
/// 代码不内联 DDL（见 spec §5.7）。
const BASELINE_SQL: &str =
    include_str!("../../../../contracts/v1/persistence/migrations/0001-baseline.sql");

/// 基线迁移版本号，写入 `schema_migration` 表。
const BASELINE_VERSION: &str = "0001-baseline";

/// 多租户迁移脚本：为 `session` 增加 `tenant` 列。
const TENANT_SQL: &str =
    include_str!("../../../../contracts/v1/persistence/migrations/0002-session-tenant.sql");

/// 多租户迁移版本号。
const TENANT_VERSION: &str = "0002-session-tenant";

/// 事件多租户迁移脚本：为 `session_event` 增加 `tenant` 列与索引。
const EVENT_TENANT_SQL: &str =
    include_str!("../../../../contracts/v1/persistence/migrations/0003-event-tenant.sql");

/// 事件多租户迁移版本号。
const EVENT_TENANT_VERSION: &str = "0003-event-tenant";

/// 依次执行全部迁移；每个脚本由 `schema_migration` 保证至多应用一次。
pub(crate) fn apply(connection: &mut Connection) -> Result<(), Error> {
    let transaction = connection.transaction().map_err(map_sqlite_error)?;
    // 0001：建表语句幂等（IF NOT EXISTS），每次都执行。
    transaction
        .execute_batch(BASELINE_SQL)
        .map_err(map_sqlite_error)?;
    transaction
        .execute(
            "INSERT OR IGNORE INTO schema_migration (version, applied_at) VALUES (?1, ?2)",
            rusqlite::params![BASELINE_VERSION, now_rfc3339()],
        )
        .map_err(map_sqlite_error)?;
    // 0002：ALTER TABLE 非幂等，仅在未应用时执行。
    if !is_applied(&transaction, TENANT_VERSION)? {
        transaction
            .execute_batch(TENANT_SQL)
            .map_err(map_sqlite_error)?;
        transaction
            .execute(
                "INSERT INTO schema_migration (version, applied_at) VALUES (?1, ?2)",
                rusqlite::params![TENANT_VERSION, now_rfc3339()],
            )
            .map_err(map_sqlite_error)?;
    }
    // 0003：事件增加租户列与索引，仅在未应用时执行。
    if !is_applied(&transaction, EVENT_TENANT_VERSION)? {
        transaction
            .execute_batch(EVENT_TENANT_SQL)
            .map_err(map_sqlite_error)?;
        transaction
            .execute(
                "INSERT INTO schema_migration (version, applied_at) VALUES (?1, ?2)",
                rusqlite::params![EVENT_TENANT_VERSION, now_rfc3339()],
            )
            .map_err(map_sqlite_error)?;
    }
    transaction.commit().map_err(map_sqlite_error)
}

/// 查询某迁移版本是否已应用。
fn is_applied(transaction: &rusqlite::Transaction<'_>, version: &str) -> Result<bool, Error> {
    let count = transaction
        .query_row(
            "SELECT COUNT(*) FROM schema_migration WHERE version = ?1",
            [version],
            |row| row.get::<_, i64>(0),
        )
        .map_err(map_sqlite_error)?;
    Ok(count > 0)
}
