//! ReAct 最小循环与运行编排。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dsh_domain::{
    ChatMessage, EventLog, FinishReason, ModelPort, ModelRequest, ModelStep, PluginEventPhase,
    PromptSource, Role, RunEvent, RunStatus, Session, SessionRepository, Tool, ToolCallStatus,
    ToolHook, ToolRegistry, Usage,
};
use dsh_types::{
    ASK_USER_QUESTION_TOOL, AgentId, ApprovalDecision, ApprovalStatus, ApprovalTicket,
    ContentBlock, Error, ErrorCode, JsonValue, PolicyDecision, QuestionDecision, QuestionItem,
    QuestionOption, QuestionStatus, QuestionTicket, RunId, SessionEvent, SessionId, TenantId,
    TimeoutAction, event_type, now_rfc3339,
};

use crate::blocking::block_on_store;
use crate::event_sink::EventSink;
use crate::policy::ToolPolicyRuntime;
use crate::run_registry::{
    RunRegistration, RunRegistry, new_approval_id, new_question_id, validate_question_timeout,
};

/// 未配置策略时的提问等待超时（秒）。
const DEFAULT_QUESTION_TIMEOUT_S: u64 = 300;

/// 运行配置。
#[derive(Debug, Clone)]
pub struct RunnerConfig {
    /// 最大步数。
    pub max_steps: usize,
    /// 工具超时。
    pub tool_timeout: Duration,
    /// 模型超时。
    pub model_timeout: Duration,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            max_steps: 8,
            tool_timeout: Duration::from_secs(5),
            model_timeout: Duration::from_secs(60),
        }
    }
}

/// 一次运行请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    /// 目标 Agent。
    pub agent_id: AgentId,
    /// 续用已有会话。
    pub session_id: Option<SessionId>,
    /// 用户输入内容块。
    pub content: Vec<ContentBlock>,
    /// 发起请求的租户；`None` 表示未启用多租户，不做归属过滤。
    pub tenant: Option<TenantId>,
}

impl RunRequest {
    /// 以纯文本构造请求。
    pub fn new(agent_id: AgentId, text: impl Into<String>) -> Self {
        Self {
            agent_id,
            session_id: None,
            content: vec![ContentBlock::text(text)],
            tenant: None,
        }
    }

    /// 以内容块构造请求。
    pub fn with_content(
        agent_id: AgentId,
        session_id: Option<SessionId>,
        content: Vec<ContentBlock>,
    ) -> Self {
        Self {
            agent_id,
            session_id,
            content,
            tenant: None,
        }
    }

    /// 设置归属租户（链式）。
    pub fn with_tenant(mut self, tenant: Option<TenantId>) -> Self {
        self.tenant = tenant;
        self
    }

    /// 校验请求是否可以进入运行。
    pub fn validate(&self) -> Result<(), Error> {
        if self.content.is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                "message content must not be empty",
            ));
        }
        if self
            .content
            .iter()
            .all(|block| block.as_text().trim().is_empty())
        {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                "message text must not be empty",
            ));
        }
        Ok(())
    }
}

/// 工具调用记录。
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallRecord {
    /// 调用 ID。
    pub tool_call_id: String,
    /// 工具名。
    pub name: String,
    /// 最终状态。
    pub status: ToolCallStatus,
    /// 参数。
    pub arguments: Option<JsonValue>,
    /// 结果。
    pub result: Option<JsonValue>,
    /// 错误。
    pub error: Option<Error>,
}

/// 运行结果。
#[derive(Debug, Clone, PartialEq)]
pub struct RunOutcome {
    /// 运行 ID。
    pub run_id: RunId,
    /// 会话 ID。
    pub session_id: SessionId,
    /// 助手文本。
    pub text: String,
    /// 工具调用记录。
    pub tool_calls: Vec<ToolCallRecord>,
    /// 终止原因。
    pub finish_reason: FinishReason,
    /// 终态。
    pub status: RunStatus,
    /// 运行错误。
    pub error: Option<Error>,
    /// 用量。
    pub usage: Option<Usage>,
}

/// Agent 运行服务。
pub struct AgentService {
    model: Arc<dyn ModelPort>,
    tools: Arc<ToolRegistry>,
    sessions: Arc<dyn SessionRepository>,
    events: Arc<dyn EventLog>,
    runs: Arc<RunRegistry>,
    config: RunnerConfig,
    /// 插件贡献的系统提示词来源；为 `None` 时不注入。
    prompts: Option<Arc<dyn PromptSource>>,
    /// 工具执行前后裁决钩子；为 `None` 时不调用。
    hooks: Option<Arc<dyn ToolHook>>,
    /// 工具策略；为 `None` 时不做策略判定。
    policy: Option<Arc<ToolPolicyRuntime>>,
}

impl AgentService {
    /// 装配运行服务。
    pub fn new(
        model: Arc<dyn ModelPort>,
        tools: Arc<ToolRegistry>,
        sessions: Arc<dyn SessionRepository>,
        events: Arc<dyn EventLog>,
        runs: Arc<RunRegistry>,
        config: RunnerConfig,
    ) -> Self {
        Self {
            model,
            tools,
            sessions,
            events,
            runs,
            config,
            prompts: None,
            hooks: None,
            policy: None,
        }
    }

    /// 注入系统提示词来源；注入的文本作为模型请求首条 system 消息，
    /// 不写入会话持久化消息。不调用则无提示词注入。
    pub fn with_prompt_source(mut self, prompts: Arc<dyn PromptSource>) -> Self {
        self.prompts = Some(prompts);
        self
    }

    /// 注入工具执行钩子；不调用则无 Hook。
    pub fn with_tool_hook(mut self, hooks: Arc<dyn ToolHook>) -> Self {
        self.hooks = Some(hooks);
        self
    }

    /// 注入工具策略；不调用则不做策略判定。
    pub fn with_tool_policy(mut self, policy: Arc<ToolPolicyRuntime>) -> Self {
        self.policy = Some(policy);
        self
    }

    /// 模型名称。
    pub fn model_name(&self) -> &'static str {
        self.model.name()
    }

    /// 工具数量。
    pub fn tool_count(&self) -> usize {
        self.tools.len()
    }

    /// 运行注册表。
    pub fn runs(&self) -> &Arc<RunRegistry> {
        &self.runs
    }

    /// 执行一次运行，并将事件写入 sink。
    ///
    /// 事件按 run 聚合后批量落库：开始时一次事务（会话创建/用户消息/运行开始），
    /// 结束时一次事务（工具调用、助手消息与终态），单 run 至多 2 次事务。
    pub async fn run(
        &self,
        request: RunRequest,
        sink: &dyn EventSink,
        trace_id: Option<String>,
    ) -> Result<RunOutcome, Error> {
        request.validate()?;

        let session_id = match &request.session_id {
            Some(id) => id.clone(),
            None => new_session_id(),
        };
        let (run_id, cancel, status) = self.runs.register(&request.agent_id, &session_id)?;
        let registration = self.runs.attach(
            request.agent_id.clone(),
            run_id.clone(),
            session_id.clone(),
            cancel,
            status,
        );
        registration.set_status(RunStatus::Running);
        let mut signal = registration.signal();

        // 未启用鉴权时（tenant=None）归默认租户，保证存储查询条件始终具体。
        let tenant = Some(request.tenant.clone().unwrap_or_else(default_tenant));
        let mut events = EventBuffer::new(session_id.clone());

        let (mut session, is_new) = match self
            .load_session(&session_id, tenant.as_ref().expect("tenant set"))
            .await?
        {
            Some(session) if session_owned_by(&session, tenant.as_ref()) => (session, false),
            Some(_) => {
                // 会话存在但不归属当前租户：按不存在处理，避免泄漏存在性。
                return Err(Error::new(
                    ErrorCode::NotFound,
                    format!("session not found: {session_id}"),
                ));
            }
            None => (
                Session::new(session_id.clone()).with_tenant(tenant.clone()),
                true,
            ),
        };
        // 指定 sessionId 但归属其它租户：load 已按租户过滤，这里再查全局归属，
        // 避免把跨租户会话当成新会话覆盖写入。
        if is_new && request.session_id.is_some() {
            let sessions = Arc::clone(&self.sessions);
            let lookup = session_id.clone();
            if block_on_store(move || sessions.owner(&lookup))
                .await?
                .is_some()
            {
                return Err(Error::new(
                    ErrorCode::NotFound,
                    format!("session not found: {session_id}"),
                ));
            }
        }
        if is_new {
            events.push(
                event_type::SESSION_CREATED,
                serde_json::json!({"agentId": request.agent_id.as_str()}),
            );
        }
        // 桌面 SSE profile 依赖该事件发出 `meta` 并登记 agentId → runId；
        // 原生 profile 跳过它，事件序列保持不变。
        sink.emit(RunEvent::Started {
            agent_id: request.agent_id.clone(),
            session_id: session_id.clone(),
            run_id: run_id.clone(),
        });
        session.active_run = Some(run_id.clone());

        let message_id = next_message_id();
        let mut messages = session.messages.clone();
        let user_message = ChatMessage {
            role: Role::User,
            content: request.content.clone(),
        };
        events.push(
            event_type::MESSAGE_APPENDED,
            message_payload(&message_id, "user", &user_message.content),
        );
        messages.push(user_message);
        events.push(
            event_type::RUN_STARTED,
            serde_json::json!({"runId": run_id.as_str()}),
        );

        // 事务 1：会话创建、用户消息与运行开始
        self.flush_events(
            events.take(),
            tenant.as_ref().expect("tenant set"),
            sink,
            &trace_id,
        )
        .await;

        let mut text = String::new();
        let mut records: Vec<ToolCallRecord> = Vec::new();
        let mut duplicates: HashMap<String, u32> = HashMap::new();
        let mut finish_reason = FinishReason::Length;

        for step in 1..=self.config.max_steps {
            let cancelled = *signal.borrow();
            if cancelled {
                return Ok(self
                    .finish_run(
                        &registration,
                        sink,
                        &trace_id,
                        &mut events,
                        &mut session,
                        &messages,
                        run_id,
                        session_id,
                        text,
                        records,
                        FinishReason::Cancelled,
                        None,
                    )
                    .await);
            }

            // 插件系统提示词只注入模型请求，不写入会话持久化消息。
            let mut request_messages = Vec::with_capacity(messages.len() + 1);
            if let Some(prompt) = self
                .prompts
                .as_ref()
                .and_then(|source| source.system_prompt())
            {
                request_messages.push(ChatMessage::text(Role::System, prompt));
            }
            request_messages.extend(messages.clone());
            let model_request = ModelRequest {
                messages: request_messages,
                tools: self.tools.descriptors(),
            };
            let model_future = self.model.step(model_request);
            let step_result = tokio::select! {
                changed = signal.changed() => {
                    let _ = changed;
                    None
                }
                timed = tokio::time::timeout(self.config.model_timeout, model_future) => Some(timed),
            };

            let Some(step_result) = step_result else {
                return Ok(self
                    .finish_run(
                        &registration,
                        sink,
                        &trace_id,
                        &mut events,
                        &mut session,
                        &messages,
                        run_id,
                        session_id,
                        text,
                        records,
                        FinishReason::Cancelled,
                        None,
                    )
                    .await);
            };

            let model_step = match step_result {
                Err(_) => {
                    let error = Error::new(ErrorCode::Timeout, "model step timed out");
                    return Ok(self
                        .finish_run(
                            &registration,
                            sink,
                            &trace_id,
                            &mut events,
                            &mut session,
                            &messages,
                            run_id,
                            session_id,
                            text,
                            records,
                            FinishReason::Error,
                            Some(error),
                        )
                        .await);
                }
                Ok(Err(error)) => {
                    return Ok(self
                        .finish_run(
                            &registration,
                            sink,
                            &trace_id,
                            &mut events,
                            &mut session,
                            &messages,
                            run_id,
                            session_id,
                            text,
                            records,
                            FinishReason::Error,
                            Some(error),
                        )
                        .await);
                }
                Ok(Ok(step)) => step,
            };

            match model_step {
                ModelStep::Text { delta } => {
                    text.push_str(&delta);
                    sink.emit(RunEvent::Chunk {
                        message_id: message_id.clone(),
                        delta: delta.clone(),
                    });
                    let message = ChatMessage::text(Role::Assistant, delta);
                    events.push(
                        event_type::MESSAGE_APPENDED,
                        message_payload(&message_id, "assistant", &message.content),
                    );
                    messages.push(message);
                    finish_reason = FinishReason::Stop;
                    break;
                }
                ModelStep::ToolCalls { calls, text: lead } => {
                    if let Some(lead) = lead {
                        text.push_str(&lead);
                        sink.emit(RunEvent::Chunk {
                            message_id: message_id.clone(),
                            delta: lead.clone(),
                        });
                        let message = ChatMessage::text(Role::Assistant, lead);
                        events.push(
                            event_type::MESSAGE_APPENDED,
                            message_payload(&message_id, "assistant", &message.content),
                        );
                        messages.push(message);
                    }

                    for call in calls {
                        let key = format!("{}:{}", call.name, call.arguments);
                        let count = duplicates.entry(key).or_insert(0);
                        *count += 1;
                        if *count > 2 {
                            let error = Error::new(
                                ErrorCode::Conflict,
                                format!("repeated tool call detected: {}", call.name),
                            );
                            return Ok(self
                                .finish_run(
                                    &registration,
                                    sink,
                                    &trace_id,
                                    &mut events,
                                    &mut session,
                                    &messages,
                                    run_id,
                                    session_id,
                                    text,
                                    records,
                                    FinishReason::Error,
                                    Some(error),
                                )
                                .await);
                        }

                        sink.emit(RunEvent::ToolCall {
                            tool_call_id: call.tool_call_id.clone(),
                            name: call.name.clone(),
                            status: ToolCallStatus::Started,
                            arguments: Some(call.arguments.clone()),
                            result: None,
                            error: None,
                        });
                        events.push(
                            event_type::TOOL_REQUESTED,
                            serde_json::json!({
                                "toolCallId": call.tool_call_id,
                                "name": call.name,
                                "arguments": call.arguments,
                            }),
                        );

                        // P15：插件工具调用进入事件流与 SSE（原生 profile 跳过）。
                        let plugin_id = plugin_id_from_tool(&call.name);
                        if let Some(plugin_id) = &plugin_id {
                            sink.emit(RunEvent::PluginToolCall {
                                plugin_id: plugin_id.clone(),
                                tool_name: call.name.clone(),
                                tool_call_id: call.tool_call_id.clone(),
                                phase: PluginEventPhase::Start,
                                success: None,
                            });
                            events.push(
                                event_type::PLUGIN_TOOL_CALL,
                                serde_json::json!({
                                    "phase": "start",
                                    "pluginId": plugin_id,
                                    "toolName": call.name,
                                    "toolCallId": call.tool_call_id,
                                }),
                            );
                        }

                        let execution = if call.name == ASK_USER_QUESTION_TOOL {
                            let timeout = self
                                .policy
                                .as_ref()
                                .map(|policy| policy.approval_timeout())
                                .unwrap_or_else(|| Duration::from_secs(DEFAULT_QUESTION_TIMEOUT_S));
                            ask_user_question(
                                self.runs.as_ref(),
                                &run_id,
                                &session_id,
                                tenant.as_ref(),
                                sink,
                                &mut signal,
                                timeout,
                                call.arguments.clone(),
                            )
                            .await
                        } else {
                            match self.tools.get(&call.name) {
                                Some(tool) => {
                                    let mut gate =
                                        self.policy.as_ref().map(|policy| ApprovalGate {
                                            policy: policy.as_ref(),
                                            runs: self.runs.as_ref(),
                                            run_id: &run_id,
                                            session_id: &session_id,
                                            tenant: tenant.as_ref(),
                                            sink,
                                            signal: &mut signal,
                                        });
                                    execute_tool(
                                        tool,
                                        self.hooks.clone(),
                                        &call.name,
                                        call.arguments.clone(),
                                        self.config.tool_timeout,
                                        gate.as_mut(),
                                    )
                                    .await
                                }
                                None => ToolOutcome::Done(Err(Error::new(
                                    ErrorCode::InvalidRequest,
                                    format!("unknown tool: {}", call.name),
                                ))),
                            }
                        };

                        let execution = match execution {
                            ToolOutcome::Cancelled => {
                                return Ok(self
                                    .finish_run(
                                        &registration,
                                        sink,
                                        &trace_id,
                                        &mut events,
                                        &mut session,
                                        &messages,
                                        run_id,
                                        session_id,
                                        text,
                                        records,
                                        FinishReason::Cancelled,
                                        None,
                                    )
                                    .await);
                            }
                            ToolOutcome::Done(result) => result,
                        };

                        if let Some(plugin_id) = &plugin_id {
                            let success = execution.is_ok();
                            sink.emit(RunEvent::PluginToolCall {
                                plugin_id: plugin_id.clone(),
                                tool_name: call.name.clone(),
                                tool_call_id: call.tool_call_id.clone(),
                                phase: PluginEventPhase::Result,
                                success: Some(success),
                            });
                            events.push(
                                event_type::PLUGIN_TOOL_CALL,
                                serde_json::json!({
                                    "phase": "result",
                                    "pluginId": plugin_id,
                                    "toolName": call.name,
                                    "toolCallId": call.tool_call_id,
                                    "success": success,
                                }),
                            );
                        }

                        match execution {
                            Ok(result) => {
                                sink.emit(RunEvent::ToolCall {
                                    tool_call_id: call.tool_call_id.clone(),
                                    name: call.name.clone(),
                                    status: ToolCallStatus::Completed,
                                    arguments: Some(call.arguments.clone()),
                                    result: Some(result.clone()),
                                    error: None,
                                });
                                events.push(
                                    event_type::TOOL_COMPLETED,
                                    serde_json::json!({
                                        "toolCallId": call.tool_call_id,
                                        "isError": false,
                                    }),
                                );
                                let message = ChatMessage::text(Role::Tool, result.to_string());
                                events.push(
                                    event_type::MESSAGE_APPENDED,
                                    message_payload(&next_message_id(), "tool", &message.content),
                                );
                                messages.push(message);
                                records.push(ToolCallRecord {
                                    tool_call_id: call.tool_call_id.clone(),
                                    name: call.name.clone(),
                                    status: ToolCallStatus::Completed,
                                    arguments: Some(call.arguments.clone()),
                                    result: Some(result),
                                    error: None,
                                });
                            }
                            Err(error) => {
                                sink.emit(RunEvent::ToolCall {
                                    tool_call_id: call.tool_call_id.clone(),
                                    name: call.name.clone(),
                                    status: ToolCallStatus::Failed,
                                    arguments: Some(call.arguments.clone()),
                                    result: None,
                                    error: Some(error.clone()),
                                });
                                events.push(
                                    event_type::TOOL_COMPLETED,
                                    serde_json::json!({
                                        "toolCallId": call.tool_call_id,
                                        "isError": true,
                                    }),
                                );
                                let message = ChatMessage::text(
                                    Role::Tool,
                                    format!("tool error: {}", error.message()),
                                );
                                events.push(
                                    event_type::MESSAGE_APPENDED,
                                    message_payload(&next_message_id(), "tool", &message.content),
                                );
                                messages.push(message);
                                records.push(ToolCallRecord {
                                    tool_call_id: call.tool_call_id.clone(),
                                    name: call.name.clone(),
                                    status: ToolCallStatus::Failed,
                                    arguments: Some(call.arguments.clone()),
                                    result: None,
                                    error: Some(error),
                                });
                            }
                        }
                    }

                    if step == self.config.max_steps {
                        finish_reason = FinishReason::Length;
                    }
                }
            }
        }

        Ok(self
            .finish_run(
                &registration,
                sink,
                &trace_id,
                &mut events,
                &mut session,
                &messages,
                run_id,
                session_id,
                text,
                records,
                finish_reason,
                None,
            )
            .await)
    }

    /// 列出归属租户的会话（`tenant` 为 `None` 时不过滤），按更新时间倒序。
    pub async fn list_sessions(
        &self,
        tenant: Option<&TenantId>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Session>, Error> {
        let sessions = Arc::clone(&self.sessions);
        let tenant_owned = tenant.cloned().unwrap_or_else(default_tenant);
        // 端口只有 limit：多取 offset 条后在内存中跳过，避免为分页扩展存储 trait。
        let fetch = limit.saturating_add(offset);
        let mut all = block_on_store(move || sessions.list(&tenant_owned, fetch)).await?;
        all.drain(..offset.min(all.len()));
        Ok(all)
    }

    /// 读取单个会话元数据；不存在或不归属租户时返回 `Ok(None)`。
    pub async fn get_session(
        &self,
        id: &SessionId,
        tenant: Option<&TenantId>,
    ) -> Result<Option<Session>, Error> {
        let sessions = Arc::clone(&self.sessions);
        let lookup = id.clone();
        let tenant_owned = tenant.cloned().unwrap_or_else(default_tenant);
        block_on_store(move || sessions.load(&lookup, &tenant_owned)).await
    }

    /// 读取会话事件分页。
    ///
    /// 会话不存在或不归属租户时返回 `not_found`，避免泄漏存在性。
    pub async fn session_events(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        tenant: Option<&TenantId>,
    ) -> Result<Vec<SessionEvent>, Error> {
        let sessions = Arc::clone(&self.sessions);
        let lookup = session_id.clone();
        let tenant_owned = tenant.cloned().unwrap_or_else(default_tenant);
        let owned = block_on_store({
            let tenant_owned = tenant_owned.clone();
            move || sessions.load(&lookup, &tenant_owned)
        })
        .await?
        .is_some();
        if !owned {
            return Err(Error::new(
                ErrorCode::NotFound,
                format!("session not found: {session_id}"),
            ));
        }

        let log = Arc::clone(&self.events);
        let target = session_id.clone();
        block_on_store(move || log.list_after(&target, after_seq, limit, &tenant_owned)).await
    }

    /// 记录插件生命周期事件到会话事件流（保留会话 `plugin-lifecycle`）。
    ///
    /// 该事件流不属于任何业务会话，用于审计与导出；不创建会话行，避免污染会话列表。
    pub async fn record_plugin_event(
        &self,
        action: &str,
        plugin_id: &str,
        tenant: Option<&TenantId>,
    ) -> Result<(), Error> {
        let session_id = SessionId::parse("plugin-lifecycle").map_err(|error| {
            Error::new(
                ErrorCode::Internal,
                format!("plugin lifecycle session id: {error}"),
            )
        })?;
        let tenant = tenant.cloned().unwrap_or_else(default_tenant);
        let mut event =
            SessionEvent::pending(session_id, event_type::PLUGIN_LIFECYCLE, now_rfc3339());
        event.payload = serde_json::json!({
            "action": action,
            "pluginId": plugin_id,
        });
        let log = Arc::clone(&self.events);
        block_on_store(move || log.append(event, &tenant)).await?;
        Ok(())
    }

    /// 审计视图：按更新时间范围分页读取会话（只读）。
    pub async fn audit_sessions(
        &self,
        tenant: Option<&TenantId>,
        from: Option<&str>,
        to: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<(Session, u64)>, usize), Error> {
        let sessions = Arc::clone(&self.sessions);
        let tenant_owned = tenant.cloned().unwrap_or_else(default_tenant);
        let from_owned = from.map(str::to_owned);
        let to_owned = to.map(str::to_owned);
        let (rows, total) = {
            let sessions_for_count = Arc::clone(&sessions);
            let tenant_for_count = tenant_owned.clone();
            let from_for_count = from_owned.clone();
            let to_for_count = to_owned.clone();
            let rows = block_on_store({
                let tenant_owned = tenant_owned.clone();
                move || {
                    sessions.list_page(
                        &tenant_owned,
                        from_owned.as_deref(),
                        to_owned.as_deref(),
                        limit,
                        offset,
                    )
                }
            })
            .await?;
            let total = block_on_store(move || {
                sessions_for_count.count(
                    &tenant_for_count,
                    from_for_count.as_deref(),
                    to_for_count.as_deref(),
                )
            })
            .await?;
            (rows, total)
        };
        // 事件数用于审计摘要；按租户读取，跨租户不可见。
        let mut items = Vec::with_capacity(rows.len());
        for session in rows {
            let log = Arc::clone(&self.events);
            let session_id = session.id.clone();
            let tenant_for_events = tenant_owned.clone();
            let event_count =
                block_on_store(move || log.last_seq(&session_id, &tenant_for_events)).await?;
            items.push((session, event_count));
        }
        Ok((items, total))
    }

    /// 读取会话；不存在的会话返回 `None`。
    async fn load_session(
        &self,
        session_id: &SessionId,
        tenant: &TenantId,
    ) -> Result<Option<Session>, Error> {
        let sessions = Arc::clone(&self.sessions);
        let session_id = session_id.clone();
        let tenant = tenant.clone();
        block_on_store(move || sessions.load(&session_id, &tenant)).await
    }

    /// 保存会话投影；失败只记日志，不影响运行结论。
    async fn persist(&self, session: &mut Session, messages: &[ChatMessage]) {
        session.messages = messages.to_vec();
        session.active_run = None;

        let sessions = Arc::clone(&self.sessions);
        let snapshot = session.clone();
        if let Err(error) = block_on_store(move || sessions.save(&snapshot)).await {
            tracing::warn!(
                code = error.code().as_str(),
                reason = error.message(),
                "会话写入失败"
            );
        }
    }

    /// 批量写入事件；失败降级为一条 `Error` 事件，不改变运行结论。
    async fn flush_events(
        &self,
        events: Vec<SessionEvent>,
        tenant: &TenantId,
        sink: &dyn EventSink,
        trace_id: &Option<String>,
    ) {
        if events.is_empty() {
            return;
        }
        let log = Arc::clone(&self.events);
        let tenant = tenant.clone();
        if let Err(error) = block_on_store(move || log.append_many(events, &tenant)).await {
            tracing::warn!(
                code = error.code().as_str(),
                reason = error.message(),
                "会话事件写入失败"
            );
            sink.emit(RunEvent::Error {
                error,
                trace_id: trace_id.clone(),
            });
        }
    }

    /// 收尾：写终态、持久化会话并返回运行结果。
    #[allow(clippy::too_many_arguments)]
    async fn finish_run(
        &self,
        registration: &RunRegistration,
        sink: &dyn EventSink,
        trace_id: &Option<String>,
        events: &mut EventBuffer,
        session: &mut Session,
        messages: &[ChatMessage],
        run_id: RunId,
        session_id: SessionId,
        text: String,
        records: Vec<ToolCallRecord>,
        finish_reason: FinishReason,
        error: Option<Error>,
    ) -> RunOutcome {
        let status = match (&error, finish_reason) {
            (Some(_), _) => RunStatus::Failed,
            (None, FinishReason::Cancelled) => RunStatus::Cancelled,
            (None, _) => RunStatus::Completed,
        };
        registration.set_status(status);

        match &error {
            Some(error) => {
                sink.emit(RunEvent::Error {
                    error: error.clone(),
                    trace_id: trace_id.clone(),
                });
                events.push(
                    event_type::RUN_FAILED,
                    serde_json::json!({"runId": run_id.as_str(), "error": error}),
                );
            }
            None if status == RunStatus::Cancelled => {
                sink.emit(RunEvent::Done {
                    finish_reason,
                    usage: None,
                });
                events.push(
                    event_type::RUN_FAILED,
                    serde_json::json!({
                        "runId": run_id.as_str(),
                        "error": {
                            "code": ErrorCode::Cancelled.as_str(),
                            "message": "run cancelled",
                        },
                    }),
                );
            }
            None => {
                sink.emit(RunEvent::Done {
                    finish_reason,
                    usage: None,
                });
                events.push(
                    event_type::RUN_COMPLETED,
                    serde_json::json!({
                        "runId": run_id.as_str(),
                        "finishReason": finish_reason.as_str(),
                    }),
                );
            }
        }

        self.persist(session, messages).await;
        let tenant = session.tenant.clone().unwrap_or_else(default_tenant);
        // 事务 2：工具调用、助手消息与终态
        self.flush_events(events.take(), &tenant, sink, trace_id)
            .await;

        outcome(
            run_id,
            session_id,
            text,
            records,
            finish_reason,
            status,
            error,
            None,
        )
    }

    /// 取消指定运行。
    ///
    /// 多租户启用时，先校验目标运行所属会话是否归属当前租户；不归属按 `not_found` 处理。
    pub async fn cancel(
        &self,
        run_id: Option<&RunId>,
        agent_id: &AgentId,
        tenant: Option<&TenantId>,
    ) -> Result<RunStatus, Error> {
        if let Some(tenant) = tenant {
            let target = run_id
                .cloned()
                .or_else(|| self.runs.last_run_for_agent(agent_id));
            if let Some(target_run) = target {
                if let Some(session_id) = self.runs.session_of_run(&target_run) {
                    let sessions = Arc::clone(&self.sessions);
                    let lookup = session_id.clone();
                    // 在途会话尚未落库时 `owner` 为 None，交由 run 注册表判定；
                    // 已落库会话按全局归属校验，跨租户一律 not_found。
                    let owner = block_on_store(move || sessions.owner(&lookup)).await?;
                    if let Some(owner) = owner {
                        if owner != *tenant {
                            return Err(Error::new(
                                ErrorCode::NotFound,
                                format!("run not found: {target_run}"),
                            ));
                        }
                    }
                }
            }
        }
        match run_id {
            Some(run_id) => self.runs.cancel_run(run_id),
            None => self.runs.cancel_agent(agent_id),
        }
    }
}

/// 判断会话是否归属指定租户；`tenant` 为 `None` 时恒真（未启用多租户）。
fn session_owned_by(session: &Session, tenant: Option<&TenantId>) -> bool {
    match tenant {
        None => true,
        Some(target) => session.tenant.as_ref() == Some(target),
    }
}

/// 工具执行结果：区分「执行完成」与「运行被取消」。
enum ToolOutcome {
    /// 执行完成（成功或失败）。
    Done(Result<JsonValue, Error>),
    /// 等待审批期间收到取消信号。
    Cancelled,
}

/// 策略判定结果。
enum GateResult {
    /// 放行，携带（可能被审批修改过的）参数。
    Allow(JsonValue),
    /// 阻断。
    Blocked(Error),
    /// 运行被取消。
    Cancelled,
}

/// 单次工具调用的审批上下文。
struct ApprovalGate<'a> {
    policy: &'a ToolPolicyRuntime,
    runs: &'a RunRegistry,
    run_id: &'a RunId,
    session_id: &'a SessionId,
    tenant: Option<&'a TenantId>,
    sink: &'a dyn EventSink,
    signal: &'a mut tokio::sync::watch::Receiver<bool>,
}

impl ApprovalGate<'_> {
    /// 按策略判定；命中 `approve` 时挂起并等待人工决策。
    async fn check(&mut self, tool_name: &str, arguments: JsonValue) -> GateResult {
        match self.policy.evaluate(tool_name, &arguments) {
            PolicyDecision::Allow => GateResult::Allow(arguments),
            PolicyDecision::Deny { reason } => {
                GateResult::Blocked(policy_error(tool_name, &reason))
            }
            PolicyDecision::Approve { reason } => {
                let policy_summary = if reason.is_empty() {
                    "approve".to_owned()
                } else {
                    reason
                };
                let approval_id = new_approval_id();
                let ticket = ApprovalTicket {
                    id: approval_id.clone(),
                    run_id: self.run_id.clone(),
                    session_id: Some(self.session_id.clone()),
                    tenant_id: self.tenant.cloned().unwrap_or_else(default_tenant),
                    tool_name: tool_name.to_owned(),
                    arguments: arguments.clone(),
                    policy: policy_summary.clone(),
                    created_at: now_rfc3339(),
                    status: ApprovalStatus::Pending,
                    resolved_at: None,
                };
                let receiver = self.runs.suspend(self.run_id, ticket);
                self.sink.emit(RunEvent::ApprovalRequired {
                    approval_id: approval_id.clone(),
                    run_id: self.run_id.clone(),
                    tool_name: tool_name.to_owned(),
                    arguments: arguments.clone(),
                    policy: policy_summary,
                });

                let runs = self.runs;
                let signal = &mut *self.signal;
                let on_timeout = self.policy.on_timeout();
                let timeout = self.policy.approval_timeout();
                tokio::select! {
                    changed = signal.changed() => {
                        let _ = changed;
                        let _ = runs.resolve_approval(
                            &approval_id,
                            ApprovalDecision::Reject {
                                reason: "run cancelled".to_owned(),
                            },
                        );
                        GateResult::Cancelled
                    }
                    received = tokio::time::timeout(timeout, receiver) => {
                        match received {
                            Ok(Ok(ApprovalDecision::Approve { arguments: modified })) => {
                                GateResult::Allow(modified.unwrap_or(arguments))
                            }
                            Ok(Ok(ApprovalDecision::Reject { reason })) => {
                                GateResult::Blocked(approval_error(tool_name, &reason))
                            }
                            Ok(Err(_)) => {
                                GateResult::Blocked(approval_error(tool_name, "approval channel closed"))
                            }
                            Err(_) => {
                                let _ = runs.resolve_approval(
                                    &approval_id,
                                    ApprovalDecision::Reject {
                                        reason: "approval timed out".to_owned(),
                                    },
                                );
                                match on_timeout {
                                    TimeoutAction::Allow => GateResult::Allow(arguments),
                                    TimeoutAction::Deny => GateResult::Blocked(Error::new(
                                        ErrorCode::Conflict,
                                        format!("tool call approval timed out: {tool_name}"),
                                    )),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 解析模型传入的 `ask_user_question` 参数为问题项列表。
///
/// 兼容两种形态：`{"questions":[{...}]}`（桌面多问题卡）与 `{"question":"..."}`；
/// 问题项缺 `id` 时按顺序生成 `q1..`，列表为空时补一条兜底问题。
fn parse_questions(arguments: &JsonValue) -> Vec<QuestionItem> {
    let raw = arguments
        .get("questions")
        .and_then(|value| value.as_array())
        .cloned()
        .or_else(|| arguments.get("question").map(|_| vec![arguments.clone()]))
        .unwrap_or_default();

    let mut items = Vec::with_capacity(raw.len());
    for (index, value) in raw.iter().enumerate() {
        let question = value
            .get("question")
            .and_then(|value| value.as_str())
            .unwrap_or("请补充信息");
        let id = value
            .get("id")
            .and_then(|value| value.as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("q{}", index + 1));
        let header = value
            .get("header")
            .and_then(|value| value.as_str())
            .map(str::to_owned);
        let multi_select = value
            .get("multiSelect")
            .or_else(|| value.get("multi_select"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let options = value
            .get("options")
            .and_then(|value| value.as_array())
            .map(|options| {
                options
                    .iter()
                    .filter_map(|option| {
                        let label = option.get("label").and_then(|value| value.as_str())?;
                        Some(QuestionOption {
                            label: label.to_owned(),
                            description: option
                                .get("description")
                                .and_then(|value| value.as_str())
                                .map(str::to_owned),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|options| !options.is_empty());
        items.push(QuestionItem {
            id,
            question: question.to_owned(),
            header,
            options,
            multi_select,
        });
    }

    if items.is_empty() {
        items.push(QuestionItem {
            id: "q1".to_owned(),
            question: "请补充信息".to_owned(),
            header: None,
            options: None,
            multi_select: false,
        });
    }
    items
}

/// 发起人工提问并挂起当前运行，等待回答/跳过/取消/超时。
///
/// 回答与跳过都作为工具成功结果返回，让模型继续后续步骤；只有取消才终止运行。
#[allow(clippy::too_many_arguments)]
async fn ask_user_question(
    runs: &RunRegistry,
    run_id: &RunId,
    session_id: &SessionId,
    tenant: Option<&TenantId>,
    sink: &dyn EventSink,
    signal: &mut tokio::sync::watch::Receiver<bool>,
    timeout: Duration,
    arguments: JsonValue,
) -> ToolOutcome {
    let timeout_ms = match validate_question_timeout(timeout) {
        Ok(value) => value,
        Err(error) => return ToolOutcome::Done(Err(error)),
    };
    let question_id = new_question_id();
    let questions = parse_questions(&arguments);
    let ticket = QuestionTicket {
        id: question_id.clone(),
        run_id: run_id.clone(),
        session_id: Some(session_id.clone()),
        tenant_id: tenant.cloned().unwrap_or_else(default_tenant),
        questions: questions.clone(),
        created_at: now_rfc3339(),
        status: QuestionStatus::Pending,
        resolved_at: None,
    };
    let mut receiver = runs.suspend_question_with_timeout(run_id, ticket, timeout_ms);
    sink.emit(RunEvent::QuestionAsked {
        question_id: question_id.clone(),
        run_id: run_id.clone(),
        questions,
    });

    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    let decision = loop {
        if runs.question_timeout_held(&question_id) {
            tokio::select! {
                changed = signal.changed() => {
                    let _ = changed;
                    let _ = runs.resolve_question(
                        &question_id,
                        QuestionDecision::Skip {
                            reason: "run cancelled".to_owned(),
                        },
                    );
                    return ToolOutcome::Cancelled;
                }
                received = &mut receiver => break received,
            }
        } else {
            tokio::select! {
                changed = signal.changed() => {
                    let _ = changed;
                    let _ = runs.resolve_question(
                        &question_id,
                        QuestionDecision::Skip {
                            reason: "run cancelled".to_owned(),
                        },
                    );
                    return ToolOutcome::Cancelled;
                }
                received = &mut receiver => break received,
                _ = tokio::time::sleep_until(deadline) => {
                    if runs.question_timeout_held(&question_id) {
                        continue;
                    }
                    let _ = runs.resolve_question(
                        &question_id,
                        QuestionDecision::Skip {
                            reason: "question timed out".to_owned(),
                        },
                    );
                    return ToolOutcome::Done(Err(Error::new(
                        ErrorCode::Timeout,
                        "ASK_TIMED_OUT: user question timed out before the user answered",
                    )));
                }
            }
        }
    };
    match decision {
        Ok(QuestionDecision::Answer(answers)) => ToolOutcome::Done(Ok(
            serde_json::json!({"submitted": true, "answers": answers}),
        )),
        Ok(QuestionDecision::Skip { reason }) => ToolOutcome::Done(Ok(
            serde_json::json!({"submitted": false, "skipped": true, "reason": reason}),
        )),
        Err(_) => ToolOutcome::Done(Ok(serde_json::json!({
            "submitted": false,
            "skipped": true,
            "reason": "question channel closed",
        }))),
    }
}

/// 策略阻断错误。
fn policy_error(tool_name: &str, reason: &str) -> Error {
    let message = if reason.is_empty() {
        format!("tool call denied by policy: {tool_name}")
    } else {
        reason.to_owned()
    };
    Error::new(ErrorCode::Conflict, message)
}

/// 审批拒绝错误。
fn approval_error(tool_name: &str, reason: &str) -> Error {
    let message = if reason.is_empty() {
        format!("tool call rejected by approval: {tool_name}")
    } else {
        reason.to_owned()
    };
    Error::new(ErrorCode::Conflict, message)
}

/// 未启用多租户时的默认租户。
fn default_tenant() -> TenantId {
    TenantId::parse("default").expect("default tenant id is valid")
}

/// 执行工具：PRE Hook → 策略审批 → 执行体 → POST Hook。
///
/// PRE Hook 的 `block`/`deny` 直接短路为 `conflict`，不执行工具也不调 POST Hook；
/// 策略命中 `approve` 时挂起等待人工决策。
async fn execute_tool(
    tool: Arc<dyn Tool>,
    hooks: Option<Arc<dyn ToolHook>>,
    tool_name: &str,
    arguments: JsonValue,
    timeout: Duration,
    gate: Option<&mut ApprovalGate<'_>>,
) -> ToolOutcome {
    if let Some(hook) = &hooks {
        let outcome = run_hook_before(Arc::clone(hook), tool_name, arguments.clone()).await;
        if outcome.blocks() {
            let reason = match &outcome.decision {
                dsh_domain::HookDecision::Block { reason }
                | dsh_domain::HookDecision::Deny { reason } => reason.clone(),
                dsh_domain::HookDecision::Allow => String::new(),
            };
            let message = if reason.is_empty() {
                format!("tool call blocked by hook: {tool_name}")
            } else {
                reason
            };
            return ToolOutcome::Done(Err(Error::new(ErrorCode::Conflict, message)));
        }
    }

    let arguments = match gate {
        Some(gate) => match gate.check(tool_name, arguments).await {
            GateResult::Allow(arguments) => arguments,
            GateResult::Blocked(error) => return ToolOutcome::Done(Err(error)),
            GateResult::Cancelled => return ToolOutcome::Cancelled,
        },
        None => arguments,
    };

    let result = execute_inner(tool, arguments, timeout).await;

    // POST 仅作通知，不改变执行结果。
    if let Some(hook) = &hooks {
        run_hook_after(Arc::clone(hook), tool_name, &result).await;
    }
    ToolOutcome::Done(result)
}

/// 工具执行体：有 `call_async` 直接 await，否则 `spawn_blocking` 执行同步 `call`。
async fn execute_inner(
    tool: Arc<dyn Tool>,
    arguments: JsonValue,
    timeout: Duration,
) -> Result<JsonValue, Error> {
    // 异步优先：命中异步入口则直接 await 并返回。
    if let Some(future) = tool.call_async(arguments.clone()) {
        return match tokio::time::timeout(timeout, future).await {
            Err(_) => Err(Error::new(ErrorCode::Timeout, "tool execution timed out")),
            Ok(result) => result,
        };
    }
    // `call_async` 返回 `None`（不借用 tool），此处可安全 move 进阻塞线程。
    let join = tokio::task::spawn_blocking(move || tool.call(arguments));
    match tokio::time::timeout(timeout, join).await {
        Err(_) => Err(Error::new(ErrorCode::Timeout, "tool execution timed out")),
        Ok(Err(error)) => Err(Error::new(
            ErrorCode::Internal,
            format!("tool task failed: {error}"),
        )),
        Ok(Ok(result)) => result,
    }
}

/// 在阻塞线程上执行同步 PRE Hook；Hook 任务自身失败也 fail-open 为放行。
async fn run_hook_before(
    hook: Arc<dyn ToolHook>,
    tool_name: &str,
    arguments: JsonValue,
) -> dsh_domain::HookOutcome {
    let name = tool_name.to_owned();
    match tokio::task::spawn_blocking(move || hook.before(&name, &arguments)).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::warn!("tool hook before task failed: {error}; failing open");
            dsh_domain::HookOutcome::allow(Duration::from_secs(0))
        }
    }
}

/// 在阻塞线程上执行同步 POST Hook（仅通知）。
async fn run_hook_after(
    hook: Arc<dyn ToolHook>,
    tool_name: &str,
    result: &Result<JsonValue, Error>,
) {
    let name = tool_name.to_owned();
    let result = result.clone();
    if let Err(error) = tokio::task::spawn_blocking(move || hook.after(&name, &result)).await {
        tracing::warn!("tool hook after task failed: {error}");
    }
}

/// 单次运行的事件缓冲。
///
/// 事件先聚合在内存，按 run 分两次事务落库，避免 ReAct 循环逐步写放大。
struct EventBuffer {
    session_id: SessionId,
    events: Vec<SessionEvent>,
}

impl EventBuffer {
    fn new(session_id: SessionId) -> Self {
        Self {
            session_id,
            events: Vec::new(),
        }
    }

    fn push(&mut self, event_type: &str, payload: JsonValue) {
        self.events.push(
            SessionEvent::pending(self.session_id.clone(), event_type, now_rfc3339())
                .with_payload(payload),
        );
    }

    fn take(&mut self) -> Vec<SessionEvent> {
        std::mem::take(&mut self.events)
    }
}

/// 构造 `message.appended` 载荷。
fn message_payload(message_id: &str, role: &str, content: &[ContentBlock]) -> JsonValue {
    serde_json::json!({
        "messageId": message_id,
        "role": role,
        "content": serde_json::to_value(content).unwrap_or(JsonValue::Null),
    })
}

#[allow(clippy::too_many_arguments)]
fn outcome(
    run_id: RunId,
    session_id: SessionId,
    text: String,
    tool_calls: Vec<ToolCallRecord>,
    finish_reason: FinishReason,
    status: RunStatus,
    error: Option<Error>,
    usage: Option<Usage>,
) -> RunOutcome {
    RunOutcome {
        run_id,
        session_id,
        text,
        tool_calls,
        finish_reason,
        status,
        error,
        usage,
    }
}

fn next_message_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    format!("msg-{}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

fn new_session_id() -> SessionId {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    SessionId::parse(format!("sess-{millis}-{counter}")).expect("generated session id is valid")
}

/// 从 `plugin__<pluginId>__<tool>` 解析插件 ID。
fn plugin_id_from_tool(name: &str) -> Option<String> {
    let rest = name.strip_prefix("plugin__")?;
    let (plugin_id, _tool) = rest.split_once("__")?;
    if plugin_id.is_empty() {
        None
    } else {
        Some(plugin_id.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use dsh_domain::{
        BoxFuture, EventLog, HookDecision, HookOutcome, ModelRequest, ModelStep, PromptSource,
        Role, Tool, ToolHook, ToolRegistry,
    };
    use dsh_infra::{
        ClockTool, EchoTool, FakeModel, FakeScript, InMemorySessionEventLog,
        InMemorySessionRepository,
    };
    use dsh_types::{
        Error, ErrorCode, JsonSchema, JsonValue, PolicyAction, PolicyRule, SessionEvent,
        TimeoutAction, ToolCallRequest, ToolDescriptor, ToolPolicy, event_type,
    };

    use super::*;
    use crate::event_sink::CollectSink;

    fn registry() -> Arc<ToolRegistry> {
        let registry = ToolRegistry::default();
        registry.register(Arc::new(EchoTool));
        registry.register(Arc::new(ClockTool));
        Arc::new(registry)
    }

    fn test_tenant() -> &'static TenantId {
        static TENANT: std::sync::OnceLock<TenantId> = std::sync::OnceLock::new();
        TENANT.get_or_init(|| TenantId::parse("default").expect("default tenant"))
    }

    fn service_with_log(
        model: Arc<dyn ModelPort>,
        max_steps: usize,
        events: Arc<dyn EventLog>,
    ) -> (Arc<AgentService>, Arc<InMemorySessionRepository>) {
        let sessions = Arc::new(InMemorySessionRepository::default());
        let runs = Arc::new(RunRegistry::default());
        let service = AgentService::new(
            model,
            registry(),
            sessions.clone(),
            events,
            runs,
            RunnerConfig {
                max_steps,
                tool_timeout: Duration::from_secs(2),
                model_timeout: Duration::from_secs(2),
            },
        );
        (Arc::new(service), sessions)
    }

    fn service(
        model: Arc<dyn ModelPort>,
        max_steps: usize,
    ) -> (Arc<AgentService>, Arc<InMemorySessionRepository>) {
        service_with_log(
            model,
            max_steps,
            Arc::new(InMemorySessionEventLog::default()),
        )
    }

    fn agent() -> AgentId {
        AgentId::parse("agent-1").expect("valid")
    }

    #[tokio::test]
    async fn echo_model_finishes_with_stop() {
        let (service, _sessions) = service(Arc::new(FakeModel::new(FakeScript::Echo)), 4);
        let sink = CollectSink::default();
        let outcome = service
            .run(RunRequest::new(agent(), "hi"), &sink, None)
            .await
            .expect("run");
        assert_eq!(outcome.text, "echo: hi");
        assert_eq!(outcome.finish_reason, FinishReason::Stop);
        assert_eq!(outcome.status, RunStatus::Completed);
        let events = sink.events();
        assert!(matches!(events.last(), Some(RunEvent::Done { .. })));
    }

    #[tokio::test]
    async fn tool_script_executes_clock_and_summarizes() {
        let (service, _sessions) = service(Arc::new(FakeModel::new(FakeScript::Tool)), 4);
        let sink = CollectSink::default();
        let outcome = service
            .run(RunRequest::new(agent(), "time"), &sink, None)
            .await
            .expect("run");
        assert_eq!(outcome.tool_calls.len(), 1);
        assert_eq!(outcome.tool_calls[0].name, "clock");
        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Completed);
        assert!(outcome.text.starts_with("observed: "));
        let events = sink.events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, RunEvent::ToolCall { .. }))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn plugin_tool_call_emits_and_persists_events() {
        struct PluginNow;
        impl Tool for PluginNow {
            fn descriptor(&self) -> ToolDescriptor {
                ToolDescriptor::new("plugin__demo__now", "插件时间", JsonSchema::empty_object())
            }

            fn call(&self, _arguments: JsonValue) -> Result<JsonValue, Error> {
                Ok(serde_json::json!({"now": "2026-11-29T00:00:00Z"}))
            }
        }

        struct PluginModel;
        impl ModelPort for PluginModel {
            fn step<'a>(
                &'a self,
                _request: ModelRequest,
            ) -> BoxFuture<'a, Result<ModelStep, Error>> {
                Box::pin(async move {
                    Ok(ModelStep::ToolCalls {
                        calls: vec![ToolCallRequest {
                            tool_call_id: "call-plugin-1".to_owned(),
                            name: "plugin__demo__now".to_owned(),
                            arguments: serde_json::json!({}),
                        }],
                        text: None,
                    })
                })
            }

            fn name(&self) -> &'static str {
                "plugin"
            }
        }

        let registry = ToolRegistry::default();
        registry.register(Arc::new(PluginNow));
        let log = Arc::new(InMemorySessionEventLog::default());
        let service = AgentService::new(
            Arc::new(PluginModel),
            Arc::new(registry),
            Arc::new(InMemorySessionRepository::default()),
            log.clone(),
            Arc::new(RunRegistry::default()),
            RunnerConfig {
                max_steps: 1,
                tool_timeout: Duration::from_secs(2),
                model_timeout: Duration::from_secs(2),
            },
        );
        let sink = CollectSink::default();
        let outcome = service
            .run(RunRequest::new(agent(), "time"), &sink, None)
            .await
            .expect("run");

        let plugin_events: Vec<_> = sink
            .events()
            .into_iter()
            .filter_map(|event| match event {
                RunEvent::PluginToolCall {
                    plugin_id,
                    phase,
                    success,
                    ..
                } => Some((plugin_id, phase, success)),
                _ => None,
            })
            .collect();
        assert_eq!(
            plugin_events,
            vec![
                ("demo".to_owned(), PluginEventPhase::Start, None),
                ("demo".to_owned(), PluginEventPhase::Result, Some(true)),
            ]
        );

        let stored = log
            .list_after(&outcome.session_id, 0, 100, test_tenant())
            .expect("list");
        let persisted: Vec<_> = stored
            .iter()
            .filter(|event| event.event_type == event_type::PLUGIN_TOOL_CALL)
            .collect();
        assert_eq!(persisted.len(), 2);
        assert_eq!(persisted[0].payload["phase"], "start");
        assert_eq!(persisted[0].payload["pluginId"], "demo");
        assert_eq!(persisted[1].payload["phase"], "result");
        assert_eq!(persisted[1].payload["success"], true);

        service
            .record_plugin_event("activated", "demo", None)
            .await
            .expect("record lifecycle");
        let lifecycle_session = SessionId::parse("plugin-lifecycle").expect("session id");
        let lifecycle = log
            .list_after(&lifecycle_session, 0, 10, test_tenant())
            .expect("list lifecycle");
        assert_eq!(lifecycle.len(), 1);
        assert_eq!(lifecycle[0].event_type, event_type::PLUGIN_LIFECYCLE);
        assert_eq!(lifecycle[0].payload["action"], "activated");
        assert_eq!(lifecycle[0].payload["pluginId"], "demo");
    }

    #[tokio::test]
    async fn step_limit_finishes_with_length() {
        struct InfiniteToolModel {
            counter: AtomicUsize,
        }

        impl ModelPort for InfiniteToolModel {
            fn step<'a>(
                &'a self,
                _request: ModelRequest,
            ) -> BoxFuture<'a, Result<ModelStep, Error>> {
                let index = self.counter.fetch_add(1, Ordering::Relaxed);
                Box::pin(async move {
                    Ok(ModelStep::ToolCalls {
                        calls: vec![ToolCallRequest {
                            tool_call_id: format!("call-{index}"),
                            name: "echo".to_owned(),
                            arguments: serde_json::json!({"text": index.to_string()}),
                        }],
                        text: None,
                    })
                })
            }

            fn name(&self) -> &'static str {
                "infinite"
            }
        }

        let model = Arc::new(InfiniteToolModel {
            counter: AtomicUsize::new(0),
        });
        let (service, _sessions) = service(model, 3);
        let outcome = service
            .run(
                RunRequest::new(agent(), "loop"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("run");
        assert_eq!(outcome.finish_reason, FinishReason::Length);
        assert_eq!(outcome.status, RunStatus::Completed);
        assert_eq!(outcome.tool_calls.len(), 3);
    }

    #[tokio::test]
    async fn repeated_tool_call_is_rejected() {
        struct StuckModel;

        impl ModelPort for StuckModel {
            fn step<'a>(
                &'a self,
                _request: ModelRequest,
            ) -> BoxFuture<'a, Result<ModelStep, Error>> {
                Box::pin(async move {
                    Ok(ModelStep::ToolCalls {
                        calls: vec![ToolCallRequest {
                            tool_call_id: "call-same".to_owned(),
                            name: "echo".to_owned(),
                            arguments: serde_json::json!({"text": "same"}),
                        }],
                        text: None,
                    })
                })
            }

            fn name(&self) -> &'static str {
                "stuck"
            }
        }

        let (service, _sessions) = service(Arc::new(StuckModel), 6);
        let outcome = service
            .run(
                RunRequest::new(agent(), "loop"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("run");
        assert_eq!(outcome.status, RunStatus::Failed);
        assert_eq!(
            outcome.error.as_ref().map(Error::code),
            Some(ErrorCode::Conflict)
        );
    }

    #[tokio::test]
    async fn cancel_interrupts_running_model() {
        struct SlowModel;

        impl ModelPort for SlowModel {
            fn step<'a>(
                &'a self,
                _request: ModelRequest,
            ) -> BoxFuture<'a, Result<ModelStep, Error>> {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Ok(ModelStep::Text {
                        delta: "late".to_owned(),
                    })
                })
            }

            fn name(&self) -> &'static str {
                "slow"
            }
        }

        let (service, _sessions) = service(Arc::new(SlowModel), 2);
        let sink = Arc::new(CollectSink::default());
        let running = {
            let service = Arc::clone(&service);
            let sink = Arc::clone(&sink);
            tokio::spawn(async move {
                service
                    .run(RunRequest::new(agent(), "wait"), sink.as_ref(), None)
                    .await
            })
        };

        for _ in 0..100 {
            if !service.runs().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let status = service.cancel(None, &agent(), None).await.expect("cancel");
        assert_eq!(status, RunStatus::Running);
        let outcome = running.await.expect("join").expect("run");
        assert_eq!(outcome.finish_reason, FinishReason::Cancelled);
        assert_eq!(outcome.status, RunStatus::Cancelled);
        assert!(sink.events().iter().any(|event| matches!(
            event,
            RunEvent::Done {
                finish_reason: FinishReason::Cancelled,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn cancel_is_idempotent_after_completion() {
        struct SlowModel;

        impl ModelPort for SlowModel {
            fn step<'a>(
                &'a self,
                _request: ModelRequest,
            ) -> BoxFuture<'a, Result<ModelStep, Error>> {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    Ok(ModelStep::Text {
                        delta: "late".to_owned(),
                    })
                })
            }

            fn name(&self) -> &'static str {
                "slow"
            }
        }

        let (service, _sessions) = service(Arc::new(SlowModel), 2);
        let running = {
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                service
                    .run(
                        RunRequest::new(agent(), "wait"),
                        &CollectSink::default(),
                        None,
                    )
                    .await
            })
        };
        for _ in 0..100 {
            if !service.runs().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            service.cancel(None, &agent(), None).await.expect("cancel"),
            RunStatus::Running
        );
        let outcome = running.await.expect("join").expect("run");
        assert_eq!(outcome.status, RunStatus::Cancelled);
        assert_eq!(
            service
                .cancel(Some(&outcome.run_id), &agent(), None)
                .await
                .expect("repeat cancel"),
            RunStatus::Cancelled
        );
    }

    #[tokio::test]
    async fn tool_directory_is_sorted() {
        let registry = registry();
        let names: Vec<String> = registry
            .descriptors()
            .into_iter()
            .map(|descriptor| descriptor.name)
            .collect();
        assert_eq!(names, vec!["clock".to_owned(), "echo".to_owned()]);
    }

    #[tokio::test]
    async fn session_history_is_reused() {
        let (service, sessions) = service(Arc::new(FakeModel::new(FakeScript::Echo)), 2);
        let first = service
            .run(
                RunRequest::new(agent(), "one"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("first");
        let second_request = RunRequest::with_content(
            agent(),
            Some(first.session_id.clone()),
            vec![ContentBlock::text("two")],
        );
        let second = service
            .run(second_request, &CollectSink::default(), None)
            .await
            .expect("second");
        assert_eq!(first.session_id, second.session_id);
        let session = sessions
            .load(&second.session_id, test_tenant())
            .expect("load")
            .expect("session");
        assert_eq!(session.messages.len(), 4);
        assert_eq!(session.messages[0].role, Role::User);
        assert_eq!(session.messages[1].role, Role::Assistant);
    }

    #[tokio::test]
    async fn concurrent_session_is_rejected() {
        struct SlowModel;

        impl ModelPort for SlowModel {
            fn step<'a>(
                &'a self,
                _request: ModelRequest,
            ) -> BoxFuture<'a, Result<ModelStep, Error>> {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    Ok(ModelStep::Text {
                        delta: "done".to_owned(),
                    })
                })
            }

            fn name(&self) -> &'static str {
                "slow"
            }
        }

        let (service, _sessions) = service(Arc::new(SlowModel), 2);
        let session = SessionId::parse("sess-shared").expect("valid");
        fn make_request(session: &SessionId) -> RunRequest {
            RunRequest::with_content(
                agent(),
                Some(session.clone()),
                vec![ContentBlock::text("x")],
            )
        }

        let first = {
            let service = Arc::clone(&service);
            let session = session.clone();
            tokio::spawn(async move {
                service
                    .run(make_request(&session), &CollectSink::default(), None)
                    .await
            })
        };
        for _ in 0..100 {
            if !service.runs().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let error = service
            .run(make_request(&session), &CollectSink::default(), None)
            .await
            .expect_err("conflict");
        assert_eq!(error.code(), ErrorCode::Conflict);
        first.await.expect("join").expect("first run");
    }

    #[tokio::test]
    async fn unknown_tool_is_reported_as_failed() {
        struct UnknownToolModel;

        impl ModelPort for UnknownToolModel {
            fn step<'a>(
                &'a self,
                _request: ModelRequest,
            ) -> BoxFuture<'a, Result<ModelStep, Error>> {
                Box::pin(async move {
                    Ok(ModelStep::ToolCalls {
                        calls: vec![ToolCallRequest {
                            tool_call_id: "call-x".to_owned(),
                            name: "missing".to_owned(),
                            arguments: JsonValue::Object(serde_json::Map::new()),
                        }],
                        text: None,
                    })
                })
            }

            fn name(&self) -> &'static str {
                "unknown"
            }
        }

        let (service, _sessions) = service(Arc::new(UnknownToolModel), 2);
        let sink = CollectSink::default();
        let outcome = service
            .run(RunRequest::new(agent(), "x"), &sink, None)
            .await
            .expect("run");
        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Failed);
        assert_eq!(
            outcome.tool_calls[0].error.as_ref().map(Error::code),
            Some(ErrorCode::InvalidRequest)
        );
    }

    #[tokio::test]
    async fn tool_run_records_complete_event_sequence() {
        let log = Arc::new(InMemorySessionEventLog::default());
        let (service, _sessions) =
            service_with_log(Arc::new(FakeModel::new(FakeScript::Tool)), 4, log.clone());

        let outcome = service
            .run(
                RunRequest::new(agent(), "time"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("run");

        let events = log
            .list_after(&outcome.session_id, 0, 100, test_tenant())
            .expect("list");
        let types: Vec<&str> = events
            .iter()
            .map(|event| event.event_type.as_str())
            .collect();
        assert_eq!(
            types,
            vec![
                event_type::SESSION_CREATED,
                event_type::MESSAGE_APPENDED,
                event_type::RUN_STARTED,
                event_type::TOOL_REQUESTED,
                event_type::TOOL_COMPLETED,
                event_type::MESSAGE_APPENDED,
                event_type::MESSAGE_APPENDED,
                event_type::RUN_COMPLETED,
            ]
        );
        assert_eq!(
            events.iter().map(|event| event.seq).collect::<Vec<_>>(),
            (1..=8).collect::<Vec<_>>(),
            "seq 连续且从 1 开始"
        );

        let requested = &events[3];
        assert_eq!(requested.payload["name"], "clock");
        let completed = &events[4];
        assert_eq!(completed.payload["isError"], false);
        assert_eq!(events[7].payload["finishReason"], "stop");
    }

    #[tokio::test]
    async fn event_write_failure_keeps_run_conclusion() {
        struct FailingLog;

        impl EventLog for FailingLog {
            fn append(
                &self,
                _event: SessionEvent,
                _tenant: &TenantId,
            ) -> Result<SessionEvent, Error> {
                Err(Error::new(
                    ErrorCode::StorageUnavailable,
                    "event log unavailable",
                ))
            }

            fn list_after(
                &self,
                _session_id: &SessionId,
                _after_seq: u64,
                _limit: usize,
                _tenant: &TenantId,
            ) -> Result<Vec<SessionEvent>, Error> {
                Ok(Vec::new())
            }

            fn last_seq(&self, _session_id: &SessionId, _tenant: &TenantId) -> Result<u64, Error> {
                Ok(0)
            }
        }

        let (service, _sessions) = service_with_log(
            Arc::new(FakeModel::new(FakeScript::Echo)),
            4,
            Arc::new(FailingLog),
        );
        let sink = CollectSink::default();

        let outcome = service
            .run(RunRequest::new(agent(), "hi"), &sink, None)
            .await
            .expect("run");

        assert_eq!(outcome.text, "echo: hi", "事件写入失败不影响正文");
        assert_eq!(outcome.finish_reason, FinishReason::Stop);
        assert_eq!(outcome.status, RunStatus::Completed);
        assert!(sink.events().iter().any(|event| matches!(
            event,
            RunEvent::Error { error, .. } if error.code() == ErrorCode::StorageUnavailable
        )));
    }

    #[tokio::test]
    async fn events_are_written_in_at_most_two_batches() {
        struct CountingLog {
            inner: InMemorySessionEventLog,
            batches: AtomicUsize,
        }

        impl EventLog for CountingLog {
            fn append(
                &self,
                event: SessionEvent,
                tenant: &TenantId,
            ) -> Result<SessionEvent, Error> {
                self.inner.append(event, tenant)
            }

            fn append_many(
                &self,
                events: Vec<SessionEvent>,
                tenant: &TenantId,
            ) -> Result<Vec<SessionEvent>, Error> {
                self.batches.fetch_add(1, Ordering::Relaxed);
                self.inner.append_many(events, tenant)
            }

            fn list_after(
                &self,
                session_id: &SessionId,
                after_seq: u64,
                limit: usize,
                tenant: &TenantId,
            ) -> Result<Vec<SessionEvent>, Error> {
                self.inner.list_after(session_id, after_seq, limit, tenant)
            }

            fn last_seq(&self, session_id: &SessionId, tenant: &TenantId) -> Result<u64, Error> {
                self.inner.last_seq(session_id, tenant)
            }
        }

        let log = Arc::new(CountingLog {
            inner: InMemorySessionEventLog::default(),
            batches: AtomicUsize::new(0),
        });
        let (service, _sessions) =
            service_with_log(Arc::new(FakeModel::new(FakeScript::Tool)), 4, log.clone());

        let outcome = service
            .run(
                RunRequest::new(agent(), "time"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("run");

        assert!(
            log.batches.load(Ordering::Relaxed) <= 2,
            "单 run 事件写入至多 2 次事务"
        );
        assert_eq!(
            log.inner
                .list_after(&outcome.session_id, 0, 100, test_tenant())
                .expect("list")
                .len(),
            8,
            "批量写入不丢事件"
        );
    }

    #[tokio::test]
    async fn resumed_session_sees_first_round_content() {
        struct HistoryModel {
            seen: Mutex<Vec<Vec<String>>>,
        }

        impl ModelPort for HistoryModel {
            fn step<'a>(
                &'a self,
                request: ModelRequest,
            ) -> BoxFuture<'a, Result<ModelStep, Error>> {
                let texts: Vec<String> =
                    request.messages.iter().map(ChatMessage::as_text).collect();
                Box::pin(async move {
                    let round = {
                        let mut seen = self.seen.lock().expect("lock");
                        seen.push(texts);
                        seen.len()
                    };
                    Ok(ModelStep::Text {
                        delta: format!("round-{round}"),
                    })
                })
            }

            fn name(&self) -> &'static str {
                "history"
            }
        }

        let model = Arc::new(HistoryModel {
            seen: Mutex::new(Vec::new()),
        });
        let (service, _sessions) = service(model.clone(), 2);

        let first = service
            .run(
                RunRequest::new(agent(), "one"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("first");
        let second = service
            .run(
                RunRequest::with_content(
                    agent(),
                    Some(first.session_id.clone()),
                    vec![ContentBlock::text("two")],
                ),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("second");

        assert_eq!(second.text, "round-2");
        let seen = model.seen.lock().expect("lock");
        assert_eq!(seen.len(), 2);
        assert_eq!(
            seen[1],
            vec!["one".to_owned(), "round-1".to_owned(), "two".to_owned()],
            "第二轮模型请求应包含首轮的用户与助手消息"
        );
    }

    #[tokio::test]
    async fn plugin_system_prompt_is_injected_but_not_persisted() {
        struct StaticPrompt(&'static str);
        impl PromptSource for StaticPrompt {
            fn system_prompt(&self) -> Option<String> {
                Some(self.0.to_string())
            }
        }

        struct CaptureModel {
            requests: Mutex<Vec<Vec<(Role, String)>>>,
        }
        impl ModelPort for CaptureModel {
            fn step<'a>(
                &'a self,
                request: ModelRequest,
            ) -> BoxFuture<'a, Result<ModelStep, Error>> {
                let snapshot: Vec<(Role, String)> = request
                    .messages
                    .iter()
                    .map(|message| (message.role, message.as_text()))
                    .collect();
                self.requests.lock().expect("lock").push(snapshot);
                Box::pin(async move {
                    Ok(ModelStep::Text {
                        delta: "ok".to_owned(),
                    })
                })
            }

            fn name(&self) -> &'static str {
                "capture"
            }
        }

        let model = Arc::new(CaptureModel {
            requests: Mutex::new(Vec::new()),
        });
        let sessions = Arc::new(InMemorySessionRepository::default());
        let runs = Arc::new(RunRegistry::default());
        let service = Arc::new(
            AgentService::new(
                model.clone(),
                registry(),
                sessions.clone(),
                Arc::new(InMemorySessionEventLog::default()),
                runs,
                RunnerConfig {
                    max_steps: 2,
                    tool_timeout: Duration::from_secs(2),
                    model_timeout: Duration::from_secs(2),
                },
            )
            .with_prompt_source(Arc::new(StaticPrompt("be helpful"))),
        );

        let outcome = service
            .run(
                RunRequest::new(agent(), "hi"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("run");

        let requests = model.requests.lock().expect("lock");
        assert_eq!(requests.len(), 1, "应只发起一次模型请求");
        let first = &requests[0];
        assert_eq!(first[0].0, Role::System, "首条应为系统提示词");
        assert_eq!(first[0].1, "be helpful");
        assert_eq!(first[1].0, Role::User);
        assert_eq!(first[1].1, "hi");

        let session = sessions
            .load(&outcome.session_id, test_tenant())
            .expect("load")
            .expect("session");
        assert!(
            session.messages.iter().all(|m| m.role != Role::System),
            "系统提示词不得写入会话持久化消息"
        );
    }

    /// 计数工具：验证 deny 短路时工具确实未被执行。
    #[derive(Default)]
    struct CountingTool {
        calls: AtomicUsize,
    }

    impl Tool for CountingTool {
        fn descriptor(&self) -> ToolDescriptor {
            ToolDescriptor::new("counting", "计数工具", JsonSchema::empty_object())
        }

        fn call(&self, _arguments: JsonValue) -> Result<JsonValue, Error> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(serde_json::json!({"ok": true}))
        }
    }

    /// 固定裁决的 Hook，记录 after 调用次数。
    struct StaticHook {
        decision: HookDecision,
        after_calls: AtomicUsize,
    }

    impl StaticHook {
        fn new(decision: HookDecision) -> Self {
            Self {
                decision,
                after_calls: AtomicUsize::new(0),
            }
        }
    }

    impl ToolHook for StaticHook {
        fn before(&self, _tool: &str, _arguments: &JsonValue) -> HookOutcome {
            HookOutcome {
                decision: self.decision.clone(),
                duration: Duration::ZERO,
            }
        }

        fn after(&self, _tool: &str, _result: &Result<JsonValue, Error>) -> HookOutcome {
            self.after_calls.fetch_add(1, Ordering::Relaxed);
            HookOutcome::allow(Duration::ZERO)
        }
    }

    /// 第一次调用工具 `counting`，之后返回文本。
    struct ToolThenText {
        called: AtomicUsize,
    }

    impl ModelPort for ToolThenText {
        fn step<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, Result<ModelStep, Error>> {
            let index = self.called.fetch_add(1, Ordering::Relaxed);
            Box::pin(async move {
                if index == 0 {
                    Ok(ModelStep::ToolCalls {
                        calls: vec![ToolCallRequest {
                            tool_call_id: "call-1".to_owned(),
                            name: "counting".to_owned(),
                            arguments: serde_json::json!({"text": "x"}),
                        }],
                        text: None,
                    })
                } else {
                    Ok(ModelStep::Text {
                        delta: "done".to_owned(),
                    })
                }
            })
        }

        fn name(&self) -> &'static str {
            "tool-then-text"
        }
    }

    fn hooked_service(
        tool: Arc<CountingTool>,
        hook: Arc<StaticHook>,
    ) -> (Arc<AgentService>, Arc<InMemorySessionRepository>) {
        let registry = ToolRegistry::default();
        registry.register(tool as Arc<dyn Tool>);
        let sessions = Arc::new(InMemorySessionRepository::default());
        let service = AgentService::new(
            Arc::new(ToolThenText {
                called: AtomicUsize::new(0),
            }),
            Arc::new(registry),
            sessions.clone(),
            Arc::new(InMemorySessionEventLog::default()),
            Arc::new(RunRegistry::default()),
            RunnerConfig {
                max_steps: 4,
                tool_timeout: Duration::from_secs(2),
                model_timeout: Duration::from_secs(2),
            },
        )
        .with_tool_hook(hook);
        (Arc::new(service), sessions)
    }

    #[tokio::test]
    async fn deny_hook_short_circuits_tool_execution() {
        let tool = Arc::new(CountingTool::default());
        let hook = Arc::new(StaticHook::new(HookDecision::Deny {
            reason: "not allowed".to_owned(),
        }));
        let (service, _sessions) = hooked_service(tool.clone(), hook.clone());

        let outcome = service
            .run(
                RunRequest::new(agent(), "go"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("run");

        assert_eq!(outcome.tool_calls.len(), 1);
        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Failed);
        assert_eq!(
            outcome.tool_calls[0].error.as_ref().map(Error::code),
            Some(ErrorCode::Conflict),
            "deny 短路应为 conflict"
        );
        assert_eq!(
            outcome.tool_calls[0].error.as_ref().map(Error::message),
            Some("not allowed"),
            "回填 Hook 拒绝原因"
        );
        assert_eq!(
            tool.calls.load(Ordering::Relaxed),
            0,
            "deny 短路时工具不得执行"
        );
        assert_eq!(
            hook.after_calls.load(Ordering::Relaxed),
            0,
            "deny 短路不调用 POST Hook"
        );
        assert_eq!(outcome.text, "done", "运行继续到下一模型步");
    }

    #[tokio::test]
    async fn allow_hook_executes_tool_and_calls_after() {
        let tool = Arc::new(CountingTool::default());
        let hook = Arc::new(StaticHook::new(HookDecision::Allow));
        let (service, _sessions) = hooked_service(tool.clone(), hook.clone());

        let outcome = service
            .run(
                RunRequest::new(agent(), "go"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("run");

        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Completed);
        assert_eq!(tool.calls.load(Ordering::Relaxed), 1, "allow 放行执行工具");
        assert_eq!(
            hook.after_calls.load(Ordering::Relaxed),
            1,
            "执行后调用一次 POST Hook"
        );
        assert_eq!(outcome.text, "done");
    }

    fn policy_runtime(
        action: PolicyAction,
        timeout: Duration,
        on_timeout: TimeoutAction,
    ) -> Arc<ToolPolicyRuntime> {
        Arc::new(ToolPolicyRuntime::new(
            ToolPolicy {
                rules: vec![PolicyRule {
                    tool: "counting".to_owned(),
                    action,
                    arguments: Vec::new(),
                    reason: None,
                }],
                default: PolicyAction::Allow,
            },
            timeout,
            on_timeout,
        ))
    }

    fn policy_service(
        tool: Arc<CountingTool>,
        policy: Arc<ToolPolicyRuntime>,
    ) -> Arc<AgentService> {
        let registry = ToolRegistry::default();
        registry.register(tool as Arc<dyn Tool>);
        Arc::new(
            AgentService::new(
                Arc::new(ToolThenText {
                    called: AtomicUsize::new(0),
                }),
                Arc::new(registry),
                Arc::new(InMemorySessionRepository::default()),
                Arc::new(InMemorySessionEventLog::default()),
                Arc::new(RunRegistry::default()),
                RunnerConfig {
                    max_steps: 4,
                    tool_timeout: Duration::from_secs(2),
                    model_timeout: Duration::from_secs(2),
                },
            )
            .with_tool_policy(policy),
        )
    }

    /// 等待运行挂起并返回审批单 ID。
    async fn wait_pending(service: &AgentService) -> String {
        for _ in 0..400 {
            if let Some(ticket) = service.runs().pending_approvals(None).first() {
                return ticket.id.clone();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("run did not suspend for approval");
    }

    #[tokio::test]
    async fn policy_allow_executes_tool() {
        let tool = Arc::new(CountingTool::default());
        let service = policy_service(
            tool.clone(),
            policy_runtime(
                PolicyAction::Allow,
                Duration::from_secs(2),
                TimeoutAction::Deny,
            ),
        );

        let outcome = service
            .run(
                RunRequest::new(agent(), "go"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("run");

        assert_eq!(outcome.status, RunStatus::Completed);
        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Completed);
        assert_eq!(tool.calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn policy_deny_short_circuits_tool() {
        let tool = Arc::new(CountingTool::default());
        let service = policy_service(
            tool.clone(),
            policy_runtime(
                PolicyAction::Deny,
                Duration::from_secs(2),
                TimeoutAction::Deny,
            ),
        );

        let outcome = service
            .run(
                RunRequest::new(agent(), "go"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("run");

        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Failed);
        assert_eq!(
            outcome.tool_calls[0].error.as_ref().map(Error::code),
            Some(ErrorCode::Conflict)
        );
        assert_eq!(tool.calls.load(Ordering::Relaxed), 0);
        assert_eq!(outcome.text, "done");
    }

    #[tokio::test]
    async fn policy_approve_resumes_after_approval() {
        let tool = Arc::new(CountingTool::default());
        let service = policy_service(
            tool.clone(),
            policy_runtime(
                PolicyAction::Approve,
                Duration::from_secs(2),
                TimeoutAction::Deny,
            ),
        );
        let sink = Arc::new(CollectSink::default());
        let running = {
            let service = Arc::clone(&service);
            let sink = Arc::clone(&sink);
            tokio::spawn(async move {
                service
                    .run(RunRequest::new(agent(), "go"), sink.as_ref(), None)
                    .await
            })
        };

        let approval_id = wait_pending(&service).await;
        service
            .runs()
            .resolve_approval(&approval_id, ApprovalDecision::Approve { arguments: None })
            .expect("approve");
        let outcome = running.await.expect("join").expect("run");

        assert_eq!(outcome.status, RunStatus::Completed);
        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Completed);
        assert_eq!(tool.calls.load(Ordering::Relaxed), 1);
        assert!(sink.events().iter().any(|event| matches!(
            event,
            RunEvent::ApprovalRequired { approval_id: id, .. } if id == &approval_id
        )));
        assert!(service.runs().pending_approvals(None).is_empty());
    }

    #[tokio::test]
    async fn policy_approve_rejects_tool_but_run_continues() {
        let tool = Arc::new(CountingTool::default());
        let service = policy_service(
            tool.clone(),
            policy_runtime(
                PolicyAction::Approve,
                Duration::from_secs(2),
                TimeoutAction::Deny,
            ),
        );
        let running = {
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                service
                    .run(
                        RunRequest::new(agent(), "go"),
                        &CollectSink::default(),
                        None,
                    )
                    .await
            })
        };

        let approval_id = wait_pending(&service).await;
        service
            .runs()
            .resolve_approval(
                &approval_id,
                ApprovalDecision::Reject {
                    reason: "not this time".to_owned(),
                },
            )
            .expect("reject");
        let outcome = running.await.expect("join").expect("run");

        assert_eq!(outcome.status, RunStatus::Completed);
        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Failed);
        assert_eq!(
            outcome.tool_calls[0].error.as_ref().map(Error::message),
            Some("not this time")
        );
        assert_eq!(tool.calls.load(Ordering::Relaxed), 0);
        assert_eq!(outcome.text, "done");
    }

    #[tokio::test]
    async fn policy_approval_timeout_defaults_to_deny() {
        let tool = Arc::new(CountingTool::default());
        let service = policy_service(
            tool.clone(),
            policy_runtime(
                PolicyAction::Approve,
                Duration::from_millis(20),
                TimeoutAction::Deny,
            ),
        );

        let outcome = service
            .run(
                RunRequest::new(agent(), "go"),
                &CollectSink::default(),
                None,
            )
            .await
            .expect("run");

        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Failed);
        assert_eq!(
            outcome.tool_calls[0].error.as_ref().map(Error::code),
            Some(ErrorCode::Conflict)
        );
        assert_eq!(tool.calls.load(Ordering::Relaxed), 0);
        assert!(service.runs().pending_approvals(None).is_empty());
    }

    #[tokio::test]
    async fn policy_approval_cancel_ends_run() {
        let tool = Arc::new(CountingTool::default());
        let service = policy_service(
            tool.clone(),
            policy_runtime(
                PolicyAction::Approve,
                Duration::from_secs(5),
                TimeoutAction::Deny,
            ),
        );
        let running = {
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                service
                    .run(
                        RunRequest::new(agent(), "go"),
                        &CollectSink::default(),
                        None,
                    )
                    .await
            })
        };

        let _approval_id = wait_pending(&service).await;
        service.cancel(None, &agent(), None).await.expect("cancel");
        let outcome = running.await.expect("join").expect("run");

        assert_eq!(outcome.status, RunStatus::Cancelled);
        assert_eq!(outcome.finish_reason, FinishReason::Cancelled);
        assert_eq!(tool.calls.load(Ordering::Relaxed), 0);
    }

    /// 第一次调用 `ask_user_question`，之后返回文本。
    struct AskThenText {
        called: AtomicUsize,
    }

    impl ModelPort for AskThenText {
        fn step<'a>(&'a self, _request: ModelRequest) -> BoxFuture<'a, Result<ModelStep, Error>> {
            let index = self.called.fetch_add(1, Ordering::Relaxed);
            Box::pin(async move {
                if index == 0 {
                    Ok(ModelStep::ToolCalls {
                        calls: vec![ToolCallRequest {
                            tool_call_id: "call-q".to_owned(),
                            name: ASK_USER_QUESTION_TOOL.to_owned(),
                            arguments: serde_json::json!({
                                "questions": [{
                                    "id": "q1",
                                    "question": "继续执行？",
                                    "header": "确认",
                                    "options": [{"label": "是"}, {"label": "否"}],
                                    "multiSelect": false
                                }]
                            }),
                        }],
                        text: None,
                    })
                } else {
                    Ok(ModelStep::Text {
                        delta: "done".to_owned(),
                    })
                }
            })
        }

        fn name(&self) -> &'static str {
            "ask-then-text"
        }
    }

    fn question_service(timeout: Duration) -> Arc<AgentService> {
        let policy = Arc::new(ToolPolicyRuntime::new(
            ToolPolicy::default(),
            timeout,
            TimeoutAction::Deny,
        ));
        Arc::new(
            AgentService::new(
                Arc::new(AskThenText {
                    called: AtomicUsize::new(0),
                }),
                Arc::new(ToolRegistry::default()),
                Arc::new(InMemorySessionRepository::default()),
                Arc::new(InMemorySessionEventLog::default()),
                Arc::new(RunRegistry::default()),
                RunnerConfig {
                    max_steps: 4,
                    tool_timeout: Duration::from_secs(2),
                    model_timeout: Duration::from_secs(2),
                },
            )
            .with_tool_policy(policy),
        )
    }

    async fn wait_pending_question(service: &AgentService) -> String {
        for _ in 0..400 {
            if let Some(ticket) = service.runs().pending_questions(None).first() {
                return ticket.id.clone();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("run did not suspend for question");
    }

    #[tokio::test]
    async fn question_answer_resumes_run() {
        let service = question_service(Duration::from_secs(2));
        let sink = Arc::new(CollectSink::default());
        let running = {
            let service = Arc::clone(&service);
            let sink = Arc::clone(&sink);
            tokio::spawn(async move {
                service
                    .run(RunRequest::new(agent(), "go"), sink.as_ref(), None)
                    .await
            })
        };

        let question_id = wait_pending_question(&service).await;
        assert!(sink.events().iter().any(|event| matches!(
            event,
            RunEvent::QuestionAsked { question_id: id, questions, .. }
                if id == &question_id && questions.len() == 1
        )));
        service
            .runs()
            .resolve_question(
                &question_id,
                QuestionDecision::Answer(vec![dsh_types::QuestionAnswer {
                    id: "q1".to_owned(),
                    selected: vec!["是".to_owned()],
                    custom: None,
                }]),
            )
            .expect("answer");
        let outcome = running.await.expect("join").expect("run");

        assert_eq!(outcome.status, RunStatus::Completed);
        assert_eq!(outcome.text, "done");
        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Completed);
        assert_eq!(
            outcome.tool_calls[0]
                .result
                .as_ref()
                .and_then(|result| result.get("submitted"))
                .and_then(|value| value.as_bool()),
            Some(true)
        );
        assert!(service.runs().pending_questions(None).is_empty());
    }

    #[tokio::test]
    async fn question_skip_continues_run() {
        let service = question_service(Duration::from_secs(2));
        let running = {
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                service
                    .run(
                        RunRequest::new(agent(), "go"),
                        &CollectSink::default(),
                        None,
                    )
                    .await
            })
        };

        let question_id = wait_pending_question(&service).await;
        service
            .runs()
            .resolve_question(
                &question_id,
                QuestionDecision::Skip {
                    reason: "not now".to_owned(),
                },
            )
            .expect("skip");
        let outcome = running.await.expect("join").expect("run");

        assert_eq!(outcome.status, RunStatus::Completed);
        assert_eq!(outcome.text, "done");
        assert_eq!(
            outcome.tool_calls[0]
                .result
                .as_ref()
                .and_then(|result| result.get("skipped"))
                .and_then(|value| value.as_bool()),
            Some(true)
        );
        assert!(service.runs().pending_questions(None).is_empty());
    }

    #[tokio::test]
    async fn question_timeout_fails_with_ask_timed_out_and_rejects_late_answer() {
        let service = question_service(Duration::from_millis(60));
        let running = {
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                service
                    .run(
                        RunRequest::new(agent(), "go"),
                        &CollectSink::default(),
                        None,
                    )
                    .await
            })
        };
        let question_id = wait_pending_question(&service).await;
        assert_eq!(
            service.runs().question_timeout_ms(&question_id),
            Some(60),
            "记录本次阻塞时长"
        );
        let outcome = running.await.expect("join").expect("run");

        assert_eq!(outcome.status, RunStatus::Completed);
        assert_eq!(outcome.text, "done");
        let record = &outcome.tool_calls[0];
        assert_eq!(record.status, ToolCallStatus::Failed);
        let error = record.error.as_ref().expect("timeout error");
        assert_eq!(error.code(), ErrorCode::Timeout);
        assert!(
            error.message().contains("ASK_TIMED_OUT"),
            "message: {}",
            error.message()
        );
        assert!(service.runs().pending_questions(None).is_empty());
        assert!(service.runs().question_timeout(&question_id).is_none());
        // 超时后的问题单立即终态，迟到回答被拒绝
        let late = service
            .runs()
            .resolve_question(&question_id, QuestionDecision::Answer(vec![]));
        assert_eq!(late.expect_err("late answer").code(), ErrorCode::Conflict);
    }

    #[tokio::test]
    async fn question_hold_timeout_prevents_expiry_and_accepts_late_answer() {
        let service = question_service(Duration::from_millis(40));
        let running = {
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                service
                    .run(
                        RunRequest::new(agent(), "go"),
                        &CollectSink::default(),
                        None,
                    )
                    .await
            })
        };

        let question_id = wait_pending_question(&service).await;
        assert!(service.runs().hold_question_timeout(&question_id));
        assert!(service.runs().question_timeout_held(&question_id));
        let view = service
            .runs()
            .question_timeout(&question_id)
            .expect("timeout view");
        assert!(view.held);
        assert!(view.remaining_ms.is_none());
        assert_eq!(
            service.runs().question_timeout_ms(&question_id),
            Some(40),
            "记录本次阻塞时长"
        );

        // 超过原截止时间后仍保持待回答
        tokio::time::sleep(Duration::from_millis(90)).await;
        assert_eq!(service.runs().pending_questions(None).len(), 1);
        assert!(!running.is_finished());

        service
            .runs()
            .resolve_question(
                &question_id,
                QuestionDecision::Answer(vec![dsh_types::QuestionAnswer {
                    id: "q1".to_owned(),
                    selected: vec!["是".to_owned()],
                    custom: None,
                }]),
            )
            .expect("answer after hold");
        let outcome = running.await.expect("join").expect("run");

        assert_eq!(outcome.status, RunStatus::Completed);
        assert_eq!(outcome.tool_calls[0].status, ToolCallStatus::Completed);
        assert!(
            service.runs().question_timeout(&question_id).is_none(),
            "已决问题超时状态清理"
        );
    }

    #[tokio::test]
    async fn question_cancel_ends_run() {
        let service = question_service(Duration::from_secs(5));
        let running = {
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                service
                    .run(
                        RunRequest::new(agent(), "go"),
                        &CollectSink::default(),
                        None,
                    )
                    .await
            })
        };

        let _question_id = wait_pending_question(&service).await;
        service.cancel(None, &agent(), None).await.expect("cancel");
        let outcome = running.await.expect("join").expect("run");

        assert_eq!(outcome.status, RunStatus::Cancelled);
        assert_eq!(outcome.finish_reason, FinishReason::Cancelled);
        assert!(service.runs().pending_questions(None).is_empty());
    }
}
