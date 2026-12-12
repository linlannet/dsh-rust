-- 0002 多租户：session 增加归属租户列
--
-- 约束（对齐 docs/0.2.3/design.md §六）：
--   1. 只新增列，不修改既有列；
--   2. tenant 允许为 NULL：NULL 表示多租户启用前的历史会话，
--      启用鉴权后对任一具体租户均不可见，避免跨租户泄漏；
--   3. 本脚本非幂等（ALTER TABLE ADD COLUMN 重复执行会报错），
--      由 schema_migration 表保证只应用一次。

ALTER TABLE session ADD COLUMN tenant TEXT;
