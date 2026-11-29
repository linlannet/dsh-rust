# 0002 多租户说明

## 变更

为 `session` 表新增 `tenant TEXT` 列，标识会话归属的租户。配合运行时的鉴权层（`DSH_API_KEY` / `DSH_API_KEYS`），实现会话与事件的行级隔离。

## 空值语义

- `tenant IS NULL`：多租户启用前写入的历史会话，或未配置鉴权时写入的会话。
- 未配置鉴权（无 API key）：租户上下文为 `None`，列表与读取不做过滤，`NULL` 会话可见（向后兼容）。
- 已配置鉴权：请求携带的 key 解析出具体租户 `T`，只允许访问 `tenant = T` 的会话；`NULL` 会话对任何租户均不可见，避免跨租户泄漏。

## 迁移策略

1. **只增列**：不修改既有列与数据，旧版本二进制仍可读写（忽略新增列）。
2. **一次应用**：`ALTER TABLE ADD COLUMN` 非幂等，由 `schema_migration` 表记录版本号 `0002-session-tenant`，重复打开数据库时跳过。
3. **无回填**：历史行保持 `NULL`。如需把历史会话划归某租户，由运维侧显式 `UPDATE session SET tenant = ? WHERE tenant IS NULL`，运行时不自动回填。

## 验收

- 旧库（0001）打开后自动应用 0002，既有会话的 `tenant` 为 `NULL`。
- 配置 `DSH_API_KEYS` 后，不同 key 只能看到各自租户的会话；历史 `NULL` 会话不出现。
- 未配置 key 时行为与 0001 完全一致。
