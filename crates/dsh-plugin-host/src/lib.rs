//! JVM 插件宿主客户端。
//!
//! 通过 stdio 上的换行分隔 JSON-RPC 2.0 驱动宿主进程；
//! 协议定义见 `contracts/v1/plugin-host`。

pub mod client;
pub mod hook;
pub mod lifecycle;
pub mod prompts;
pub mod rpc;
pub mod security;
pub mod supervisor;
pub mod tool;
pub mod transport;

pub use client::{HostNotification, InitializeInfo, PluginHostClient};
pub use hook::{DEFAULT_HOOK_TIMEOUT, PluginHook, map_invoke_result};
pub use lifecycle::{
    ContainerMode, InstallRequest, PluginHostConfig, PluginHostService, RuntimeType,
};
pub use prompts::{PromptSegment, PromptSet};
pub use rpc::{Incoming, MAX_FRAME_BYTES, PROTOCOL_VERSION, RpcError};
pub use security::{Manifest, Permissions, load_manifest, sign_manifest, verify_manifest};
pub use supervisor::{
    BackoffPolicy, DEFAULT_INITIAL_BACKOFF, DEFAULT_MAX_ATTEMPTS, DEFAULT_MAX_BACKOFF,
    DEFAULT_POLL_INTERVAL, PluginHostSupervisor,
};
pub use tool::{PluginTool, map_call_result, prefixed_tool_name};
pub use transport::{HostConfig, HostProcess, ReadLine, StdioReader, StdioWriter, WriteLine};
