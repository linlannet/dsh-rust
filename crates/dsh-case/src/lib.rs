//! 用例编排。
//!
//! ReAct 最小循环：模型推理 → 工具执行 → 结果回填 → 再推理 → 终止。

mod blocking;

pub mod connector;
pub mod event_sink;
pub mod model;
pub mod policy;
pub mod run_registry;
pub mod runner;

pub use connector::ConnectorAccounts;
pub use dsh_domain::ToolRegistry;
pub use event_sink::{CollectSink, EventSink};
pub use model::{ModelRuntime, SaveModelInput};
pub use policy::ToolPolicyRuntime;
pub use run_registry::{
    MAX_QUESTION_TIMEOUT_MS, RunRegistration, RunRegistry, new_approval_id, new_run_id,
    validate_question_timeout,
};
pub use runner::{AgentService, RunOutcome, RunRequest, RunnerConfig, ToolCallRecord};
