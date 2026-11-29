//! 鉴权与多租户中间件：API Key → 租户解析，请求级 `Tenant` 提取。
//!
//! 支持两种凭证头（任一即可）：
//! - `X-API-Key: <key>`（桌面端默认，见 `dsh-desktop/src/lib/http.ts`）
//! - `Authorization: Bearer <key>`（外部 API 调用）
//!
//! 未配置任何 key 时鉴权关闭（`enabled()` 为 false），所有请求放行且租户为 `None`，
//! 保持与 0.2.2 的向后兼容。配置 key 后，除 `/health` 外所有端点均需有效 key，
//! 缺失或无效返回 401 信封（`A0401`）。

use std::collections::HashMap;
use std::convert::Infallible;

use axum::extract::{FromRequestParts, State};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::Response;
use dsh_types::{ErrorCode, TenantId};

use crate::compat;
use crate::router::AppState;
use crate::routes;

/// 默认租户名：裸 key（未指定 `:tenant`）归属此租户。
pub const DEFAULT_TENANT: &str = "default";

/// 鉴权配置：key → 租户映射。配置为空即视为未启用鉴权。
#[derive(Debug, Clone, Default)]
pub struct AuthConfig {
    keys: HashMap<String, TenantId>,
}

impl AuthConfig {
    /// 是否启用鉴权（配置了至少一个 key）。
    pub fn enabled(&self) -> bool {
        !self.keys.is_empty()
    }

    /// 由运行时配置构造：合并单 key（`DSH_API_KEY`）与多 key（`DSH_API_KEYS`）。
    pub fn from_config(api_key: Option<&str>, api_keys: Option<&str>) -> Self {
        let mut keys = HashMap::new();
        if let Some(value) = api_key {
            insert_entry(&mut keys, value);
        }
        if let Some(value) = api_keys {
            for entry in value.split(',') {
                insert_entry(&mut keys, entry);
            }
        }
        Self { keys }
    }

    /// 解析凭证并返回对应租户；key 不存在返回 `None`。
    pub fn resolve(&self, key: &str) -> Option<TenantId> {
        self.keys.get(key).cloned()
    }
}

/// 插入单条 `key[:tenant]` 配置；空 key 跳过，非法 tenant 回退默认租户。
fn insert_entry(keys: &mut HashMap<String, TenantId>, entry: &str) {
    let entry = entry.trim();
    if entry.is_empty() {
        return;
    }
    let (key, tenant) = match entry.split_once(':') {
        Some((key, tenant)) => (key.trim(), tenant.trim()),
        None => (entry, DEFAULT_TENANT),
    };
    if key.is_empty() {
        return;
    }
    let tenant_id = TenantId::parse(tenant)
        .unwrap_or_else(|_| TenantId::parse(DEFAULT_TENANT).expect("default tenant id 始终合法"));
    keys.insert(key.to_string(), tenant_id);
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

/// 全局鉴权中间件：未启用则放行并写入空租户；启用则校验 key 并注入租户上下文。
pub async fn require_auth(
    State(state): State<AppState>,
    mut request: axum::http::Request<axum::body::Body>,
    next: Next,
) -> Response {
    if !state.auth.enabled() {
        request.extensions_mut().insert(TenantContext(None));
        return next.run(request).await;
    }
    // /health 免鉴权。
    if request.uri().path() == routes::HEALTH {
        request.extensions_mut().insert(TenantContext(None));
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn multi_keys_with_tenant_mapping() {
        let auth = AuthConfig::from_config(None, Some("k1:t1,k2:t2, k3 "));
        assert_eq!(auth.resolve("k1").unwrap().as_str(), "t1");
        assert_eq!(auth.resolve("k2").unwrap().as_str(), "t2");
        // 裸 key（尾部带空格）→ 默认租户。
        assert_eq!(auth.resolve("k3").unwrap().as_str(), DEFAULT_TENANT);
        // 未知 key → None。
        assert_eq!(auth.resolve("unknown"), None);
    }

    #[test]
    fn invalid_tenant_falls_back_to_default() {
        // 含空格的非法 tenant id → 回退默认租户，key 仍有效。
        let auth = AuthConfig::from_config(None, Some("k:bad tenant id"));
        assert_eq!(auth.resolve("k").unwrap().as_str(), DEFAULT_TENANT);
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
        // X-API-Key 优先。
        assert_eq!(extract_key(&headers).as_deref(), Some("from-header"));

        headers.remove("x-api-key");
        assert_eq!(extract_key(&headers).as_deref(), Some("from-bearer"));
    }
}
