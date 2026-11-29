# 0003 事件多租户

为会话事件日志增加行级租户归属，支撑 0.2.3 的多租户隔离（A16）。

## 变更

```sql
ALTER TABLE session_event ADD COLUMN tenant TEXT NOT NULL DEFAULT 'default';
-- 重建表以把 UNIQUE(session_id, seq) 改为 UNIQUE(session_id, tenant, seq)
CREATE TABLE session_event_v3 (..., UNIQUE (session_id, tenant, seq));
INSERT INTO session_event_v3 SELECT ... FROM session_event;
DROP TABLE session_event;
ALTER TABLE session_event_v3 RENAME TO session_event;
CREATE INDEX idx_session_event_tenant ON session_event (tenant, session_id, seq);
```

## 语义

- 既有事件（0.2.2 及更早）自动归属 `default` 租户，不丢数据。
- 事件读取与序号分配均以 `(tenant, session_id)` 为作用域；跨租户访问按不存在处理。
- 会话投影侧 `session.tenant` 允许为 `NULL`（0002 遗留），查询统一用
  `COALESCE(tenant, 'default')`，保证历史会话对默认租户可见。
- 脚本非幂等，由 `schema_migration` 保证只应用一次。
