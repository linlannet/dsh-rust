//! 上游模型列表发现：按渠道协议代理请求并解析模型编码。

use std::time::Duration;

use dsh_domain::{BoxFuture, DiscoveryRequest, ModelDiscovery};
use dsh_types::{Error, ErrorCode};
use serde_json::Value;

/// Anthropic 模型列表要求的版本头。
const ANTHROPIC_VERSION: &str = "2023-06-01";
/// 发现请求超时。
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);

/// HTTP 模型发现适配器。
#[derive(Debug, Clone)]
pub struct HttpModelDiscovery {
    client: reqwest::Client,
}

impl HttpModelDiscovery {
    /// 构造 15 秒超时的发现客户端。
    pub fn new() -> Result<Self, Error> {
        let client = reqwest::Client::builder()
            .timeout(DISCOVERY_TIMEOUT)
            .build()
            .map_err(|error| {
                Error::new(
                    ErrorCode::Internal,
                    format!("failed to build discovery client: {error}"),
                )
            })?;
        Ok(Self { client })
    }
}

impl ModelDiscovery for HttpModelDiscovery {
    fn discover<'a>(
        &'a self,
        request: DiscoveryRequest,
    ) -> BoxFuture<'a, Result<Vec<String>, Error>> {
        Box::pin(async move {
            let base_url = request.base_url.trim();
            if base_url.is_empty() {
                return Err(Error::new(ErrorCode::InvalidRequest, "Base URL 不能为空"));
            }
            let protocol = request.protocol.trim().to_ascii_lowercase();
            let protocol = if protocol.is_empty() {
                "openai".to_owned()
            } else {
                protocol
            };
            let url = if protocol == "ollama" {
                ollama_tags_url(base_url)
            } else {
                models_url(base_url)
            };

            let mut builder = self.client.get(&url).header("Accept", "application/json");
            let api_key = request.api_key_ref.as_deref().unwrap_or_default().trim();
            if !api_key.is_empty() {
                if protocol == "anthropic" {
                    builder = builder
                        .header("x-api-key", api_key)
                        .header("anthropic-version", ANTHROPIC_VERSION);
                } else {
                    builder = builder.bearer_auth(api_key);
                }
            }

            let response = builder.send().await.map_err(map_reqwest)?;
            let status = response.status();
            if !status.is_success() {
                let text = response.text().await.unwrap_or_default();
                return Err(Error::new(
                    ErrorCode::Unavailable,
                    format!("上游返回 HTTP {}: {}", status.as_u16(), excerpt(&text)),
                ));
            }
            let payload: Value = response.json().await.map_err(|error| {
                Error::new(
                    ErrorCode::InvalidResponse,
                    format!("解析上游模型列表失败: {error}"),
                )
            })?;
            let mut models = if protocol == "ollama" {
                parse_ollama_models(&payload)
            } else {
                parse_openai_models(&payload)
            };
            models.sort();
            models.dedup();
            Ok(models)
        })
    }
}

/// OpenAI 兼容模型列表地址：`{base}/v1/models`，已带版本段或 `/models` 时不重复拼接。
fn models_url(base_url: &str) -> String {
    let normalized = base_url.trim().trim_end_matches('/');
    if normalized.ends_with("/models") {
        return normalized.to_owned();
    }
    if has_version_path(normalized) {
        return format!("{normalized}/models");
    }
    format!("{normalized}/v1/models")
}

/// Ollama 原生端点：`{base}/api/tags`，允许用户误填 `/v1` 地址。
fn ollama_tags_url(base_url: &str) -> String {
    let normalized = base_url.trim().trim_end_matches('/');
    if normalized.ends_with("/api/tags") {
        return normalized.to_owned();
    }
    let base = normalized.strip_suffix("/v1").unwrap_or(normalized);
    format!("{base}/api/tags")
}

/// 路径中是否含 `/v<数字><可选字母>/` 段（如 `/v1`、`/v1beta`）。
fn has_version_path(url: &str) -> bool {
    url.split('/').any(|segment| {
        let Some(rest) = segment.strip_prefix('v') else {
            return false;
        };
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        digits > 0 && rest[digits..].chars().all(|c| c.is_ascii_alphabetic())
    })
}

fn parse_openai_models(payload: &Value) -> Vec<String> {
    payload
        .get("data")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(Value::as_str))
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_ollama_models(payload: &Value) -> Vec<String> {
    payload
        .get("models")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("name").and_then(Value::as_str))
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn map_reqwest(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::new(ErrorCode::Timeout, "上游模型列表请求超时")
    } else {
        Error::new(
            ErrorCode::Unavailable,
            format!("无法连接到上游服务: {error}"),
        )
    }
}

fn excerpt(body: &str) -> String {
    let trimmed = body.trim();
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(200).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_url_appends_v1_when_missing_version() {
        assert_eq!(
            models_url("https://api.deepseek.com"),
            "https://api.deepseek.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.deepseek.com/v1"),
            "https://api.deepseek.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.deepseek.com/v1/models"),
            "https://api.deepseek.com/v1/models"
        );
        assert_eq!(
            models_url("https://proxy.example.com/openai/v1beta/"),
            "https://proxy.example.com/openai/v1beta/models"
        );
    }

    #[test]
    fn ollama_url_handles_v1_suffix() {
        assert_eq!(
            ollama_tags_url("http://127.0.0.1:11434"),
            "http://127.0.0.1:11434/api/tags"
        );
        assert_eq!(
            ollama_tags_url("http://127.0.0.1:11434/v1"),
            "http://127.0.0.1:11434/api/tags"
        );
        assert_eq!(
            ollama_tags_url("http://127.0.0.1:11434/api/tags"),
            "http://127.0.0.1:11434/api/tags"
        );
    }

    #[test]
    fn parses_openai_and_ollama_payloads() {
        let openai = serde_json::json!({
            "data": [{"id": "b"}, {"id": "a"}, {"id": "a"}, {"id": "  "}]
        });
        let mut models = parse_openai_models(&openai);
        models.sort();
        models.dedup();
        assert_eq!(models, vec!["a".to_owned(), "b".to_owned()]);

        let ollama = serde_json::json!({"models": [{"name": "llama3"}, {"name": "qwen"}]});
        assert_eq!(
            parse_ollama_models(&ollama),
            vec!["llama3".to_owned(), "qwen".to_owned()]
        );
    }

    #[test]
    fn missing_data_yields_empty() {
        assert!(parse_openai_models(&serde_json::json!({})).is_empty());
        assert!(parse_ollama_models(&serde_json::json!({})).is_empty());
    }

    mod http {
        use super::*;
        use std::sync::{Arc, Mutex};

        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        /// 启动一次性 mock 上游，返回 baseUrl 与捕获的原始请求。
        async fn serve_once(
            status_line: &'static str,
            body: &'static str,
        ) -> (String, Arc<Mutex<Option<String>>>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let captured = Arc::new(Mutex::new(None));
            let sink = Arc::clone(&captured);
            tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let mut buffer = vec![0u8; 8192];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                *sink.lock().expect("lock") =
                    Some(String::from_utf8_lossy(&buffer[..read]).into_owned());
                let response = format!(
                    "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
            (format!("http://{addr}"), captured)
        }

        #[tokio::test]
        async fn openai_protocol_requests_v1_models_with_bearer() {
            let (base, captured) = serve_once(
                "HTTP/1.1 200 OK",
                r#"{"data":[{"id":"b"},{"id":"a"},{"id":"a"}]}"#,
            )
            .await;
            let discovery = HttpModelDiscovery::new().expect("client");
            let models = discovery
                .discover(DiscoveryRequest {
                    base_url: base,
                    api_key_ref: Some("sk-test".to_owned()),
                    protocol: "openai".to_owned(),
                })
                .await
                .expect("discover");
            assert_eq!(models, vec!["a".to_owned(), "b".to_owned()]);
            let request = captured.lock().expect("lock").clone().expect("request");
            assert!(request.starts_with("GET /v1/models"));
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("authorization: bearer sk-test")
            );
        }

        #[tokio::test]
        async fn anthropic_protocol_uses_api_key_headers() {
            let (base, captured) =
                serve_once("HTTP/1.1 200 OK", r#"{"data":[{"id":"claude-3"}]}"#).await;
            let discovery = HttpModelDiscovery::new().expect("client");
            let models = discovery
                .discover(DiscoveryRequest {
                    base_url: base,
                    api_key_ref: Some("sk-ant".to_owned()),
                    protocol: "anthropic".to_owned(),
                })
                .await
                .expect("discover");
            assert_eq!(models, vec!["claude-3".to_owned()]);
            let request = captured
                .lock()
                .expect("lock")
                .clone()
                .expect("request")
                .to_ascii_lowercase();
            assert!(request.contains("x-api-key: sk-ant"));
            assert!(request.contains("anthropic-version: 2023-06-01"));
        }

        #[tokio::test]
        async fn ollama_protocol_requests_api_tags() {
            let (base, captured) = serve_once(
                "HTTP/1.1 200 OK",
                r#"{"models":[{"name":"qwen"},{"name":"llama3"}]}"#,
            )
            .await;
            let discovery = HttpModelDiscovery::new().expect("client");
            let models = discovery
                .discover(DiscoveryRequest {
                    base_url: base,
                    api_key_ref: None,
                    protocol: "ollama".to_owned(),
                })
                .await
                .expect("discover");
            assert_eq!(models, vec!["llama3".to_owned(), "qwen".to_owned()]);
            let request = captured.lock().expect("lock").clone().expect("request");
            assert!(request.starts_with("GET /api/tags"));
        }

        #[tokio::test]
        async fn upstream_error_is_unavailable() {
            let (base, _) = serve_once("HTTP/1.1 401 Unauthorized", r#"{"error":"bad key"}"#).await;
            let discovery = HttpModelDiscovery::new().expect("client");
            let error = discovery
                .discover(DiscoveryRequest {
                    base_url: base,
                    api_key_ref: Some("sk".to_owned()),
                    protocol: "openai".to_owned(),
                })
                .await
                .expect_err("upstream error");
            assert_eq!(error.code(), ErrorCode::Unavailable);
        }

        #[tokio::test]
        async fn empty_base_url_is_invalid_request() {
            let discovery = HttpModelDiscovery::new().expect("client");
            let error = discovery
                .discover(DiscoveryRequest {
                    base_url: "  ".to_owned(),
                    api_key_ref: None,
                    protocol: "openai".to_owned(),
                })
                .await
                .expect_err("empty base");
            assert_eq!(error.code(), ErrorCode::InvalidRequest);
        }
    }
}
