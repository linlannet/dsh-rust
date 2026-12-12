//! OAuth2 通用工具：一次性 state、URL 编码、表单体与 Basic 认证头。
//!
//! 与 dsh-java 0.2.3 `OAuth2Support` 对齐：不引入额外 URL 依赖，
//! 百分号编码按 RFC 3986 非保留字符集实现（空格编码为 `%20`）。

use aes_gcm::aead::OsRng;
use aes_gcm::aead::rand_core::RngCore;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

/// 生成 24 字节随机 state（Base64URL 无填充）。
pub fn secure_state() -> String {
    let mut bytes = [0u8; 24];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// RFC 3986 百分号编码：仅保留 `A-Z a-z 0-9 - . _ ~`。
pub fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// 构建 `application/x-www-form-urlencoded` 表单体。
pub fn form_body(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// 构建 HTTP Basic 认证头值。
pub fn basic_auth(client_id: &str, client_secret: &str) -> String {
    let raw = format!("{client_id}:{client_secret}");
    format!("Basic {}", STANDARD.encode(raw.as_bytes()))
}

/// 构建 OAuth2 授权地址；`extra_query` 为已编码的附加参数（如 `scope=read`）。
pub fn authorize_url(
    endpoint: &str,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    extra_query: Option<&str>,
) -> String {
    let separator = if endpoint.contains('?') { '&' } else { '?' };
    let mut url = format!(
        "{endpoint}{separator}client_id={}&response_type=code&redirect_uri={}&state={}",
        percent_encode(client_id),
        percent_encode(redirect_uri),
        percent_encode(state)
    );
    if let Some(extra) = extra_query.filter(|value| !value.trim().is_empty()) {
        url.push('&');
        url.push_str(extra);
    }
    url
}
