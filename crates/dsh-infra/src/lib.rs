//! 基础设施适配器。
//!
//! 提供内存与 SQLite 两种会话仓库、会话事件日志、运行事件日志、
//! FakeModel、OpenAI 兼容模型、模型配置 JSON 仓库、内置工具与文件沙箱。

pub mod connector;
pub mod memory;
pub mod model;
pub mod sandbox;
pub mod store;
pub mod tools;

pub use connector::{
    AesGcmTokenCache, ConnectorSettings, DingTalkProvider, DingTalkSettings, FeishuProvider,
    FeishuSettings, LinearProvider, LinearSettings, NotionProvider, NotionSettings, WeComProvider,
    WeComSettings, build_connector_accounts,
};
pub use memory::{InMemoryRunEventLog, InMemorySessionEventLog, InMemorySessionRepository};
pub use model::{
    DeepSeekModel, FakeModel, FakeScript, HttpModelDiscovery, JsonModelStore,
    OpenAiCompatibleModel, RuntimeModelFactory,
};
pub use sandbox::ReadFileSandbox;
pub use store::{
    ArchivedEvent, CleanupReport, EventMaintenance, MemoryBackend, SqliteBackend, SqliteEventLog,
    SqliteSessionRepository, SqliteStore, StorageBackend, StorageParts, StorageRegistry,
    builtin_storage_names, cutoff_rfc3339, default_archive_dir,
};
pub use tools::{AskUserQuestionTool, ClockTool, EchoTool, ReadFileTool};
