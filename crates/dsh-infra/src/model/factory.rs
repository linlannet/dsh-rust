//! 按渠道配置构造模型端口。

use std::sync::Arc;
use std::time::Duration;

use dsh_domain::{ModelChannel, ModelFactory, ModelPort};
use dsh_types::{Error, ErrorCode};

use crate::model::deepseek::OpenAiCompatibleModel;
use crate::model::fake::{FakeModel, FakeScript};

/// 默认模型请求超时。
const DEFAULT_MODEL_TIMEOUT: Duration = Duration::from_secs(60);

/// 运行时模型工厂。
///
/// - `providerCode = fake` 或 `modelCode = fake` → [`FakeModel`]（离线脚本）。
/// - `protocol = openai`（缺省）→ [`OpenAiCompatibleModel`]，要求 baseUrl/apiKey/modelCode。
/// - 其它协议本版返回 `Unavailable`。
#[derive(Debug, Clone)]
pub struct RuntimeModelFactory {
    fake_script: FakeScript,
    timeout: Duration,
}

impl RuntimeModelFactory {
    /// 以假模型脚本构造工厂。
    pub fn new(fake_script: FakeScript) -> Self {
        Self {
            fake_script,
            timeout: DEFAULT_MODEL_TIMEOUT,
        }
    }

    /// 覆盖模型请求超时（链式）。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl Default for RuntimeModelFactory {
    fn default() -> Self {
        Self::new(FakeScript::Echo)
    }
}

impl ModelFactory for RuntimeModelFactory {
    fn build(&self, channel: &ModelChannel) -> Result<Arc<dyn ModelPort>, Error> {
        let model_code = channel.model_code.as_deref().unwrap_or_default().trim();
        if channel.provider_code.eq_ignore_ascii_case("fake")
            || model_code.eq_ignore_ascii_case("fake")
        {
            return Ok(Arc::new(FakeModel::new(self.fake_script)));
        }

        let protocol = channel.protocol.trim().to_ascii_lowercase();
        if protocol != "openai" {
            return Err(Error::new(
                ErrorCode::Unavailable,
                format!("本版仅支持 openai 兼容协议：{protocol}"),
            ));
        }

        let base_url = channel.base_url.as_deref().unwrap_or_default();
        let api_key = channel.api_key_ref.as_deref().unwrap_or_default();
        let model = OpenAiCompatibleModel::new(api_key, base_url, model_code)?;
        Ok(Arc::new(model.with_timeout(self.timeout)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(provider: &str, protocol: &str, model: Option<&str>) -> ModelChannel {
        ModelChannel {
            channel_code: "c1".to_owned(),
            display_name: "C1".to_owned(),
            provider_code: provider.to_owned(),
            model_code: model.map(str::to_owned),
            base_url: Some("https://api.example.com".to_owned()),
            api_key_ref: Some("sk-test".to_owned()),
            protocol: protocol.to_owned(),
            enabled: true,
            updated_at: "2026-11-30T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn fake_provider_builds_fake_model() {
        let factory = RuntimeModelFactory::default();
        let model = factory
            .build(&channel("fake", "openai", Some("fake")))
            .expect("fake");
        assert_eq!(model.name(), "fake");
    }

    #[test]
    fn openai_protocol_builds_compatible_model() {
        let factory = RuntimeModelFactory::default();
        let model = factory
            .build(&channel("deepseek", "openai", Some("deepseek-chat")))
            .expect("compatible");
        assert_eq!(model.name(), "openai-compatible");
    }

    #[test]
    fn unsupported_protocol_is_unavailable() {
        let factory = RuntimeModelFactory::default();
        let error = match factory.build(&channel("custom", "anthropic", Some("claude"))) {
            Ok(_) => panic!("expected unsupported protocol error"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::Unavailable);
    }

    #[test]
    fn missing_credentials_are_unavailable() {
        let factory = RuntimeModelFactory::default();
        let mut value = channel("custom", "openai", Some("m"));
        value.api_key_ref = None;
        let error = match factory.build(&value) {
            Ok(_) => panic!("expected missing key error"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::Unavailable);
    }
}
