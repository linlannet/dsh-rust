//! 模型适配器。

pub mod deepseek;
pub mod discovery;
pub mod factory;
pub mod fake;
pub mod store;

pub use deepseek::{DeepSeekModel, OpenAiCompatibleModel};
pub use discovery::HttpModelDiscovery;
pub use factory::RuntimeModelFactory;
pub use fake::{FakeModel, FakeScript};
pub use store::JsonModelStore;
