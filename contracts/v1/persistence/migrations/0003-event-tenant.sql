-- 0003 事件多租户：session_event 增加归属租户列，并将唯一约束改为 (session_id, tenant, seq)
--
-- 约束（对齐 docs/0.2.3/design.md §4.2）：
--   1. 只新增列与索引，不修改既有列语义；
--   2. 新列 NOT NULL DEFAULT 'default'：既有事件归默认租户，不丢数据；
--   3. 事件查询强制 `session_id + tenant` 双条件，跨租户不可见；
--   4. SQLite 无法就地修改 UNIQUE 约束，故重建表并原样搬迁数据；
--   5. 本脚本非幂等，由 schema_migration 表保证只应用一次。

ALTER TABLE session_event ADD COLUMN tenant TEXT NOT NULL DEFAULT 'default';

CREATE TABLE session_event_v3 (
    event_id     TEXT PRIMARY KEY,
    session_id   TEXT    NOT NULL,
    seq          INTEGER NOT NULL,
    type         TEXT    NOT NULL,
    timestamp    TEXT    NOT NULL,
    payload_json TEXT    NOT NULL,
    tenant       TEXT    NOT NULL DEFAULT 'default',
    UNIQUE (session_id, tenant, seq)
);

INSERT INTO session_event_v3
    (event_id, session_id, seq, type, timestamp, payload_json, tenant)
SELECT event_id, session_id, seq, type, timestamp, payload_json, tenant
FROM session_event;

DROP TABLE session_event;

ALTER TABLE session_event_v3 RENAME TO session_event;

-- 供「某租户某会话」的范围查询与归档扫描使用。
CREATE INDEX IF NOT EXISTS idx_session_event_tenant
    ON session_event (tenant, session_id, seq);
