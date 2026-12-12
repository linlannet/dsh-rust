//! 手写 CORS 中间件：回显允许的 Origin，放行鉴权相关头，处理 OPTIONS 预检。
//!
//! 不引入 tower-http（保持依赖最小化，见 docs/0.2.3/design.md §二）。
//! `DSH_CORS_ORIGINS` 未配置时回显任意 Origin（本机桌面场景）；配置后仅允许列表内来源。

use axum::extract::State;
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use crate::router::AppState;

const ALLOW_HEADERS: &str = "Content-Type, Authorization, X-API-Key, X-Tenant-Id";
const ALLOW_METHODS: &str = "GET, POST, PUT, PATCH, DELETE, OPTIONS";
const MAX_AGE: &str = "86400";

/// CORS 中间件：必须作为最外层（先于鉴权）注册，否则预检请求会被鉴权拦截。
pub async fn cors(
    State(state): State<AppState>,
    request: axum::http::Request<axum::body::Body>,
    next: Next,
) -> Response {
    let origin = request
        .headers()
        .get(axum::http::header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);

    // OPTIONS 预检：直接返回 204 + CORS 头，不进入下游。
    if request.method() == Method::OPTIONS {
        let mut response = Response::new(axum::body::Body::empty());
        *response.status_mut() = StatusCode::NO_CONTENT;
        apply_cors_headers(response.headers_mut(), origin.as_deref(), &state);
        return response;
    }

    let mut response = next.run(request).await;
    apply_cors_headers(response.headers_mut(), origin.as_deref(), &state);
    response
}

fn apply_cors_headers(headers: &mut axum::http::HeaderMap, origin: Option<&str>, state: &AppState) {
    if let Some(origin) = origin.filter(|value| state.cors_allowed(value)) {
        if let Ok(value) = HeaderValue::from_str(origin) {
            headers.insert(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        }
    }
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(ALLOW_HEADERS),
    );
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static(ALLOW_METHODS),
    );
    headers.insert(
        axum::http::header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static(MAX_AGE),
    );
}
