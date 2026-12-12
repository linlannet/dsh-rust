//! 领域模型与端口。
//!
//! 只依赖 `dsh-types`，不依赖 Web 框架、数据库驱动或具体模型 SDK。

pub mod connector;
pub mod hook;
pub mod model;
pub mod model_channel;
pub mod ports;
pub mod prompt;
pub mod run;
pub mod session;
pub mod tool;
pub mod tool_registry;

pub use connector::{
    ConnectorAccountError, ConnectorAccountPort, ConnectorAccountRegistry, ConnectorAccountService,
    ConnectorConnection, ConnectorTokenCache, ConnectorTokenGrant, validate_connector_id,
};
pub use hook::{HookDecision, HookOutcome, ToolHook};
pub use model::{BoxFuture, ChatMessage, ModelPort, ModelRequest, ModelStep, Role};
pub use model_channel::{
    DiscoveryRequest, ModelChannel, ModelDiscovery, ModelFactory, ModelStore, ModelsSnapshot,
};
pub use ports::{EventLog, SessionRepository};
pub use prompt::PromptSource;
pub use run::{FinishReason, PluginEventPhase, RunEvent, RunStatus, ToolCallStatus, Usage};
pub use session::Session;
pub use tool::Tool;
pub use tool_registry::ToolRegistry;
