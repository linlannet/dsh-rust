//! 鉴权与多租户中间件：API Key → 租户解析，请求级 `Tenant` 提取。
//!
//! 支持两种凭证头（任一即可）：
//! - `X-API-Key: <key>`（桌面端默认，见 `dsh-desktop/src/lib/http.ts`）
//! - `Authorization: Bearer <key>`（外部 API 调用）
//!
//! 未配置任何 key 时鉴权关闭（`enabled()` 为 false），所有请求放行且租户为 `None`，
//! 保持与 0.2.2 的向后兼容。配置 key 后，除白名单（`GET /health`、
//! `GET /api/harness/config/effective`）外所有端点均需有效 key，缺失或无效返回
//! 401 信封（`A0401`）。
//!
//! key 可来自 `DSH_API_KEY`（逗号分隔多值）、`DSH_API_KEYS`（`key[:tenant]`）或
//! `DSH_API_KEYS_FILE`（受限文件，每行一条 `key[:tenant]`）。运行期可通过管理端点
//! 增删 key；仅文件来源与运行期新增的 key 会回写文件，环境变量注入的 key 不落盘。
//! 响应中永远只返回掩码与指纹，绝不回显原始 key。

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::convert::Infallible;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use axum::extract::{FromRequestParts, State};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::Response;
use dsh_types::{Error, ErrorCode, TenantId};
use serde::{Deserialize, Serialize};

use crate::compat;
use crate::router::AppState;
use crate::routes;

/// 默认租户名：裸 key（未指定 `:tenant`）归属此租户。
pub const DEFAULT_TENANT: &str = "default";

/// key 来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    /// 环境变量（`DSH_API_KEY` / `DSH_API_KEYS`），不落盘。
    Env,
    /// 受限文件（`DSH_API_KEYS_FILE`）。
    File,
    /// 运行期管理端点新增。
    Managed,
}

impl KeySource {
    /// 契约字符串。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::File => "file",
            Self::Managed => "managed",
        }
    }
}

/// 单条 key 记录。
#[derive(Debug, Clone)]
struct KeyEntry {
    tenant: TenantId,
    source: KeySource,
    created_at: String,
}

impl KeyEntry {
    fn persisted(&self) -> bool {
        !matches!(self.source, KeySource::Env)
    }
}

/// 鉴权配置：key → 租户映射，运行期可增删（内部加锁）。
#[derive(Debug, Clone, Default)]
pub struct AuthConfig {
    inner: Arc<AuthState>,
}

#[derive(Debug, Default)]
struct AuthState {
    keys: RwLock<HashMap<String, KeyEntry>>,
    file: Option<PathBuf>,
}

impl AuthConfig {
    /// 是否启用鉴权（配置了至少一个 key）。
    pub fn enabled(&self) -> bool {
        !self
            .inner
            .keys
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty()
    }

    /// 当前 key 数量（启动日志用，不泄露 key）。
    pub fn len(&self) -> usize {
        self.inner
            .keys
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// 是否没有任何 key。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 由运行时配置构造：合并单/多 key（均支持逗号分隔与 `key[:tenant]`）。
    pub fn from_config(api_key: Option<&str>, api_keys: Option<&str>) -> Self {
        let config = Self::default();
        if let Some(value) = api_key {
            config.insert_from_env(value);
        }
        if let Some(value) = api_keys {
            config.insert_from_env(value);
        }
        config
    }

    /// 载入 `DSH_API_KEYS_FILE`；文件不存在视为空。读取失败返回中文错误（启动失败）。
    pub fn with_keys_file(mut self, path: Option<PathBuf>) -> Result<Self, String> {
        let Some(path) = path else {
            return Ok(self);
        };
        if path.as_os_str().is_empty() {
            return Err("DSH_API_KEYS_FILE must not be empty".to_owned());
        }
        // 合并：先载入文件条目，再以环境变量条目覆盖（环境变量优先）。
        let mut keys: HashMap<String, KeyEntry> = load_file(&path)?.into_iter().collect();
        {
            let existing = self
                .inner
                .keys
                .read()
                .unwrap_or_else(|poison| poison.into_inner());
            for (key, entry) in existing.iter() {
                keys.insert(key.clone(), entry.clone());
            }
        }
        self.inner = Arc::new(AuthState {
            keys: RwLock::new(keys),
            file: Some(path),
        });
        Ok(self)
    }

    /// 解析凭证并返回对应租户；key 不存在返回 `None`。
    pub fn resolve(&self, key: &str) -> Option<TenantId> {
        self.inner
            .keys
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(key)
            .map(|entry| entry.tenant.clone())
    }

    /// 列出脱敏后的 key 视图（按指纹排序）。
    pub fn list(&self) -> Vec<ApiKeyInfo> {
        let keys = self
            .inner
            .keys
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut entries: Vec<ApiKeyInfo> = keys
            .iter()
            .map(|(key, entry)| ApiKeyInfo {
                id: key_fingerprint(key),
                hint: mask_key(key),
                tenant: entry.tenant.as_str().to_owned(),
                source: entry.source.as_str().to_owned(),
                created_at: entry.created_at.clone(),
            })
            .collect();
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        entries
    }

    /// 新增 key（运行期管理端点）；重复 key 返回 `conflict`。
    pub fn add(&self, key: &str, tenant: Option<&str>) -> Result<ApiKeyInfo, Error> {
        let key = key.trim();
        if key.is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                "api key must not be empty",
            ));
        }
        if key.len() > 256 {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                "api key must not exceed 256 bytes",
            ));
        }
        let tenant_id = parse_tenant(tenant)?;
        let entry = KeyEntry {
            tenant: tenant_id.clone(),
            source: KeySource::Managed,
            created_at: dsh_types::now_rfc3339(),
        };
        {
            let mut keys = self
                .inner
                .keys
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            if keys.contains_key(key) {
                return Err(Error::new(ErrorCode::Conflict, "api key already exists"));
            }
            keys.insert(key.to_owned(), entry);
        }
        self.persist()?;
        Ok(ApiKeyInfo {
            id: key_fingerprint(key),
            hint: mask_key(key),
            tenant: tenant_id.as_str().to_owned(),
            source: KeySource::Managed.as_str().to_owned(),
            created_at: dsh_types::now_rfc3339(),
        })
    }

    /// 按指纹删除 key；命中返回 `true`，未命中返回 `false`。
    pub fn remove(&self, id: &str) -> Result<bool, Error> {
        let target = id.trim();
        if target.is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                "api key id is required",
            ));
        }
        let removed = {
            let mut keys = self
                .inner
                .keys
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            let victim = keys
                .keys()
                .find(|key| key_fingerprint(key) == target)
                .cloned();
            victim
                .map(|key| keys.remove(&key).is_some())
                .unwrap_or(false)
        };
        if removed {
            self.persist()?;
        }
        Ok(removed)
    }

    /// 插入环境变量来源的逗号分隔条目。
    fn insert_from_env(&self, value: &str) {
        let mut keys = self
            .inner
            .keys
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        for entry in value.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let (key, tenant) = match entry.split_once(':') {
                Some((key, tenant)) => (key.trim(), tenant.trim()),
                None => (entry, DEFAULT_TENANT),
            };
            if key.is_empty() {
                continue;
            }
            let tenant_id = parse_tenant(Some(tenant)).unwrap_or_else(|_| default_tenant());
            keys.insert(
                key.to_owned(),
                KeyEntry {
                    tenant: tenant_id,
                    source: KeySource::Env,
                    created_at: dsh_types::now_rfc3339(),
                },
            );
        }
    }

    /// 回写受限文件：仅包含文件来源与运行期新增的 key。
    fn persist(&self) -> Result<(), Error> {
        let Some(path) = &self.inner.file else {
            return Ok(());
        };
        let lines: Vec<String> = {
            let keys = self
                .inner
                .keys
                .read()
                .unwrap_or_else(|poison| poison.into_inner());
            let mut lines: Vec<String> = keys
                .iter()
                .filter(|(_, entry)| entry.persisted())
                .map(|(key, entry)| format!("{key}:{}", entry.tenant.as_str()))
                .collect();
            lines.sort();
            lines
        };
        write_file(path, &lines)
    }
}

/// 脱敏后的 key 视图（GET 响应元素）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyInfo {
    /// 指纹（仅用于删除，不可反推 key）。
    pub id: String,
    /// 掩码提示，如 `abcd***wxyz`。
    pub hint: String,
    /// 归属租户。
    pub tenant: String,
    /// 来源：`env` / `file` / `managed`。
    pub source: String,
    /// 登记时间（RFC3339）。
    pub created_at: String,
}

/// 新增 key 请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddApiKeyRequest {
    /// 原始 key。
    pub key: String,
    /// 归属租户；缺省 `default`。
    #[serde(default)]
    pub tenant: Option<String>,
}

/// 删除 key 请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveApiKeyRequest {
    /// 指纹（来自 GET 列表的 `id`）。
    pub id: String,
}

/// 从文件载入 `key[:tenant]` 行；忽略空行与 `#` 注释。
fn load_file(path: &Path) -> Result<Vec<(String, KeyEntry)>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!(
                "DSH_API_KEYS_FILE 读取失败（{}）：{error}",
                path.display()
            ));
        }
    };
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, tenant) = match line.split_once(':') {
            Some((key, tenant)) => (key.trim(), tenant.trim()),
            None => (line, DEFAULT_TENANT),
        };
        if key.is_empty() {
            continue;
        }
        let tenant_id = parse_tenant(Some(tenant)).unwrap_or_else(|_| default_tenant());
        entries.push((
            key.to_owned(),
            KeyEntry {
                tenant: tenant_id,
                source: KeySource::File,
                created_at: dsh_types::now_rfc3339(),
            },
        ));
    }
    Ok(entries)
}

/// 写入受限文件；Unix 下收紧为 0600。
fn write_file(path: &Path, lines: &[String]) -> Result<(), Error> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                Error::new(
                    ErrorCode::Internal,
                    format!("创建 API key 文件目录失败：{error}"),
                )
            })?;
        }
    }
    let mut content = lines.join("\n");
    if !content.is_empty() {
        content.push('\n');
    }
    std::fs::write(path, content).map_err(|error| {
        Error::new(
            ErrorCode::Internal,
            format!("写入 API key 文件失败：{error}"),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn parse_tenant(value: Option<&str>) -> Result<TenantId, Error> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(default_tenant()),
        Some(value) => TenantId::parse(value).map_err(|error| {
            Error::new(
                ErrorCode::InvalidRequest,
                format!("invalid tenant id: {error}"),
            )
        }),
    }
}

fn default_tenant() -> TenantId {
    TenantId::parse(DEFAULT_TENANT).expect("default tenant id 始终合法")
}

/// key 指纹：稳定哈希，仅用于管理端定位，不可反推。
fn key_fingerprint(key: &str) -> String {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// 掩码：保留首尾各 4 个字符，中间以 `***` 代替；过短时整体隐藏。
fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "***".to_owned();
    }
    let head: String = chars.iter().take(4).collect();
    let tail: String = chars
        .iter()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{head}***{tail}")
}

/// 从请求头提取凭证：优先 `X-API-Key`，其次 `Authorization: Bearer`。
fn extract_key(headers: &HeaderMap) -> Option<String> {
    if let Some(value) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        let key = value.trim();
        if !key.is_empty() {
            return Some(key.to_string());
        }
    }
    if let Some(value) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(key) = value.strip_prefix("Bearer ").map(str::trim) {
            if !key.is_empty() {
                return Some(key.to_string());
            }
        }
    }
    None
}

/// 注入到请求 extensions 的租户上下文（由中间件写入，提取器读取）。
#[derive(Debug, Clone, Default)]
pub struct TenantContext(pub Option<TenantId>);

/// 处理器提取器：当前请求的租户（`None` 表示鉴权未启用）。
#[derive(Debug, Clone, Default)]
pub struct Tenant(pub Option<TenantId>);

impl<S: Send + Sync> FromRequestParts<S> for Tenant {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let tenant = parts
            .extensions
            .get::<TenantContext>()
            .and_then(|context| context.0.clone());
        Ok(Tenant(tenant))
    }
}

/// 免鉴权白名单：`GET /health`、`GET /api/harness/config/effective` 与连接器 OAuth 回调。
///
/// 回调由浏览器直接打开（跨重定向不可附带 API Key），安全性由一次性 `code`
/// 与服务端 10 分钟有效的 `state` 校验保证（见 `ConnectorAccountService`）。
fn is_exempt(method: &axum::http::Method, path: &str) -> bool {
    if method != axum::http::Method::GET {
        return false;
    }
    path == routes::HEALTH || path == routes::CONFIG_EFFECTIVE || is_connector_callback(path)
}

/// 是否为 `/api/harness/connectors/accounts/{id}/oauth/callback`。
fn is_connector_callback(path: &str) -> bool {
    path.starts_with("/api/harness/connectors/accounts/") && path.ends_with("/oauth/callback")
}

/// 从请求头提取可选租户：`X-Tenant-Id`（仅未启用鉴权的 External 场景生效）。
fn extract_tenant(headers: &HeaderMap) -> Option<TenantId> {
    headers
        .get("x-tenant-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| TenantId::parse(value).ok())
}

/// 全局鉴权中间件：未启用则放行并写入租户上下文；启用则校验 key 并注入租户。
///
/// 租户来源优先级：API Key 映射（启用鉴权）→ `X-Tenant-Id`（未启用鉴权）→
/// `DSH_DEFAULT_TENANT`（默认 `default`）。
pub async fn require_auth(
    State(state): State<AppState>,
    mut request: axum::http::Request<axum::body::Body>,
    next: Next,
) -> Response {
    if !state.auth.enabled() {
        let tenant =
            extract_tenant(request.headers()).unwrap_or_else(|| state.default_tenant.clone());
        request.extensions_mut().insert(TenantContext(Some(tenant)));
        return next.run(request).await;
    }
    if is_exempt(request.method(), request.uri().path()) {
        request
            .extensions_mut()
            .insert(TenantContext(Some(state.default_tenant.clone())));
        return next.run(request).await;
    }
    match extract_key(request.headers()).and_then(|key| state.auth.resolve(&key)) {
        Some(tenant) => {
            request.extensions_mut().insert(TenantContext(Some(tenant)));
            next.run(request).await
        }
        None => compat::error_response(ErrorCode::Unauthorized, "missing or invalid api key"),
    }
}

/// 管理端点鉴权：配置 `DSH_PLUGIN_ADMIN_TOKEN` 时校验
/// `x-plugin-admin-token`，否则仅允许回环访问。返回 `None` 表示通过。
pub fn authorize_admin(
    state: &AppState,
    headers: &HeaderMap,
    peer: std::net::SocketAddr,
) -> Option<Response> {
    match &state.plugin_admin_token {
        Some(expected) => {
            let provided = headers
                .get("x-plugin-admin-token")
                .and_then(|value| value.to_str().ok());
            match provided {
                Some(token) if token == expected => None,
                Some(_) => Some(compat::error_response(
                    ErrorCode::Unauthorized,
                    "invalid plugin admin token",
                )),
                None => Some(compat::error_response(
                    ErrorCode::Unauthorized,
                    "missing x-plugin-admin-token",
                )),
            }
        }
        None if peer.ip().is_loopback() => None,
        None => Some(compat::error_response(
            ErrorCode::Unauthorized,
            "admin endpoints require loopback access when no token is configured",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "dsh-auth-{name}-{}-{}.keys",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        path
    }

    #[test]
    fn empty_config_disables_auth() {
        let auth = AuthConfig::default();
        assert!(!auth.enabled());
        assert_eq!(auth.resolve("anything"), None);
    }

    #[test]
    fn single_key_maps_to_default_tenant() {
        let auth = AuthConfig::from_config(Some("secret"), None);
        assert!(auth.enabled());
        let tenant = auth.resolve("secret").expect("key exists");
        assert_eq!(tenant.as_str(), DEFAULT_TENANT);
    }

    #[test]
    fn api_key_supports_comma_separated_values() {
        let auth = AuthConfig::from_config(Some("k1,k2:t2"), None);
        assert_eq!(auth.resolve("k1").unwrap().as_str(), DEFAULT_TENANT);
        assert_eq!(auth.resolve("k2").unwrap().as_str(), "t2");
        assert_eq!(auth.len(), 2);
    }

    #[test]
    fn multi_keys_with_tenant_mapping() {
        let auth = AuthConfig::from_config(None, Some("k1:t1,k2:t2, k3 "));
        assert_eq!(auth.resolve("k1").unwrap().as_str(), "t1");
        assert_eq!(auth.resolve("k2").unwrap().as_str(), "t2");
        assert_eq!(auth.resolve("k3").unwrap().as_str(), DEFAULT_TENANT);
        assert_eq!(auth.resolve("unknown"), None);
    }

    #[test]
    fn invalid_tenant_falls_back_to_default() {
        let auth = AuthConfig::from_config(None, Some("k:bad tenant id"));
        assert_eq!(auth.resolve("k").unwrap().as_str(), DEFAULT_TENANT);
    }

    #[test]
    fn list_never_exposes_raw_key() {
        let auth = AuthConfig::from_config(Some("super-secret-key"), None);
        let listed = auth.list();
        assert_eq!(listed.len(), 1);
        assert!(!listed[0].hint.contains("super-secret-key"));
        assert!(listed[0].hint.contains("***"));
        assert_eq!(listed[0].source, "env");
    }

    #[test]
    fn add_and_remove_managed_key() {
        let auth = AuthConfig::from_config(Some("env-key"), None);
        let added = auth.add("managed-key-123", Some("t1")).expect("add");
        assert_eq!(added.tenant, "t1");
        assert_eq!(auth.resolve("managed-key-123").unwrap().as_str(), "t1");

        assert!(auth.remove(&added.id).expect("remove"));
        assert!(auth.resolve("managed-key-123").is_none());
        assert!(!auth.remove(&added.id).expect("idempotent remove"));
    }

    #[test]
    fn duplicate_key_is_conflict() {
        let auth = AuthConfig::from_config(Some("dup"), None);
        let error = auth.add("dup", None).expect_err("duplicate");
        assert_eq!(error.code(), ErrorCode::Conflict);
    }

    #[test]
    fn file_keys_load_and_managed_keys_persist() {
        let path = temp_file("persist");
        std::fs::write(&path, "# comment\nfile-key:t9\n").expect("seed file");
        let auth = AuthConfig::from_config(Some("env-key"), None)
            .with_keys_file(Some(path.clone()))
            .expect("load file");
        assert_eq!(auth.resolve("file-key").unwrap().as_str(), "t9");
        assert_eq!(auth.resolve("env-key").unwrap().as_str(), DEFAULT_TENANT);

        auth.add("runtime-key", Some("t2")).expect("add");
        let text = std::fs::read_to_string(&path).expect("read file");
        assert!(text.contains("runtime-key:t2"), "{text}");
        assert!(!text.contains("env-key"), "环境变量 key 不落盘：{text}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn extract_key_supports_both_headers() {
        let mut headers = HeaderMap::new();
        assert_eq!(extract_key(&headers), None);

        headers.insert("x-api-key", "from-header".parse().unwrap());
        assert_eq!(extract_key(&headers).as_deref(), Some("from-header"));

        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer from-bearer".parse().unwrap(),
        );
        assert_eq!(extract_key(&headers).as_deref(), Some("from-header"));

        headers.remove("x-api-key");
        assert_eq!(extract_key(&headers).as_deref(), Some("from-bearer"));
    }

    #[test]
    fn whitelist_is_get_only() {
        assert!(is_exempt(&axum::http::Method::GET, routes::HEALTH));
        assert!(is_exempt(
            &axum::http::Method::GET,
            routes::CONFIG_EFFECTIVE
        ));
        assert!(!is_exempt(&axum::http::Method::POST, routes::HEALTH));
        assert!(!is_exempt(
            &axum::http::Method::GET,
            routes::DESKTOP_SESSIONS
        ));
    }
}
