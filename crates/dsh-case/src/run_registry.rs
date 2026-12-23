//! 运行注册、取消广播与会话占用。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dsh_domain::RunStatus;
use dsh_types::{
    AgentId, ApprovalDecision, ApprovalStatus, ApprovalTicket, Error, ErrorCode, QuestionDecision,
    QuestionStatus, QuestionTicket, QuestionTimeoutView, RunId, SessionId, TenantId, now_rfc3339,
};
use tokio::sync::{oneshot, watch};

/// 已结束运行的留存上限。
const FINISHED_CAPACITY: usize = 1024;
/// 已决审批单的留存上限。
const APPROVALS_CAPACITY: usize = 1024;
/// 已决问题单的留存上限。
const QUESTIONS_CAPACITY: usize = 1024;
/// 阻塞提问平台计时器上限（毫秒），与上游一致。
pub const MAX_QUESTION_TIMEOUT_MS: u64 = 2_147_483_647;

/// 阻塞提问的超时状态。
struct QuestionTimeoutEntry {
    deadline: Instant,
    timeout_ms: u64,
    held: bool,
}

/// 校验阻塞提问时长：正整数且不超过平台计时器上限，否则返回 `BAD_TIMEOUT`。
pub fn validate_question_timeout(timeout: Duration) -> Result<u64, Error> {
    let millis = timeout.as_millis();
    if millis == 0 || millis > u128::from(MAX_QUESTION_TIMEOUT_MS) {
        return Err(Error::new(
            ErrorCode::InvalidRequest,
            "BAD_TIMEOUT: timeout must fit a positive platform timer",
        ));
    }
    Ok(millis as u64)
}

/// 挂起槽：等待人工输入的运行。
///
/// 审批与提问共用同一槽位（一个 run 同一时刻只能有一个挂起），
/// 通过枚举区分类型，避免两套等待状态互相覆盖。
enum Suspension {
    /// 等待审批决策。
    Approval {
        approval_id: String,
        sender: oneshot::Sender<ApprovalDecision>,
    },
    /// 等待问题回答。
    Question {
        question_id: String,
        sender: oneshot::Sender<QuestionDecision>,
    },
}

/// 已结束运行表：按登记顺序淘汰，只保留最近 [`FINISHED_CAPACITY`] 条。
#[derive(Default)]
struct FinishedRuns {
    order: VecDeque<RunId>,
    index: HashMap<RunId, (AgentId, SessionId, RunStatus)>,
}

impl FinishedRuns {
    fn insert(
        &mut self,
        run_id: RunId,
        agent_id: AgentId,
        session_id: SessionId,
        status: RunStatus,
    ) {
        if self
            .index
            .insert(run_id.clone(), (agent_id, session_id, status))
            .is_none()
        {
            self.order.push_back(run_id);
        }
        while self.order.len() > FINISHED_CAPACITY {
            if let Some(evicted) = self.order.pop_front() {
                self.index.remove(&evicted);
            }
        }
    }

    fn get(&self, run_id: &RunId) -> Option<&(AgentId, SessionId, RunStatus)> {
        self.index.get(run_id)
    }
}

/// 单个运行的句柄。
struct RunHandle {
    agent_id: AgentId,
    session_id: SessionId,
    cancel: watch::Sender<bool>,
    status: Arc<Mutex<RunStatus>>,
}

/// 运行注册返回值：运行 ID、取消发送端与共享状态。
pub type RunHandleParts = (RunId, watch::Sender<bool>, Arc<Mutex<RunStatus>>);

/// 运行注册表。
#[derive(Default)]
pub struct RunRegistry {
    runs: Mutex<HashMap<RunId, RunHandle>>,
    sessions: Mutex<HashSet<SessionId>>,
    finished: Mutex<FinishedRuns>,
    last_agent_run: Mutex<HashMap<AgentId, RunId>>,
    /// 等待人工审批或提问的运行。
    suspended: Mutex<HashMap<RunId, Suspension>>,
    /// 审批单表（含已决记录）。
    approvals: Mutex<HashMap<String, ApprovalTicket>>,
    /// 问题单表（含已决记录）。
    questions: Mutex<HashMap<String, QuestionTicket>>,
    /// 待回答问题的阻塞超时状态（已决或 remove 时清理）。
    question_timeouts: Mutex<HashMap<String, QuestionTimeoutEntry>>,
}

/// 运行登记凭证，Drop 时自动清理并释放会话占用。
pub struct RunRegistration {
    run_id: RunId,
    agent_id: AgentId,
    session_id: SessionId,
    signal: watch::Receiver<bool>,
    status: Arc<Mutex<RunStatus>>,
    registry: Arc<RunRegistry>,
}

impl RunRegistration {
    /// 运行 ID。
    pub fn run_id(&self) -> &RunId {
        &self.run_id
    }

    /// 取消信号。
    pub fn signal(&self) -> watch::Receiver<bool> {
        self.signal.clone()
    }

    /// 当前状态。
    pub fn status(&self) -> RunStatus {
        *self
            .status
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// 更新状态。
    pub fn set_status(&self, next: RunStatus) {
        let mut status = self
            .status
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *status = next;
    }
}

impl Drop for RunRegistration {
    fn drop(&mut self) {
        let status = self.status();
        // 清理该运行的挂起槽与待决单据，避免超时/取消后残留。
        let suspension = self
            .registry
            .suspended
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&self.run_id);
        match suspension {
            Some(Suspension::Approval { approval_id, .. }) => {
                let mut approvals = self
                    .registry
                    .approvals
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                // 仅清理仍待决的审批单；已决记录保留用于重复决策判定。
                if approvals
                    .get(&approval_id)
                    .is_some_and(|ticket| ticket.status == ApprovalStatus::Pending)
                {
                    approvals.remove(&approval_id);
                }
            }
            Some(Suspension::Question { question_id, .. }) => {
                let mut questions = self
                    .registry
                    .questions
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                // 仅清理仍待回答的问题单；已决记录保留用于重复回答判定。
                if questions
                    .get(&question_id)
                    .is_some_and(|ticket| ticket.status == QuestionStatus::Pending)
                {
                    questions.remove(&question_id);
                }
                drop(questions);
                self.registry
                    .question_timeouts
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .remove(&question_id);
            }
            None => {}
        }
        if let Ok(mut runs) = self.registry.runs.lock() {
            runs.remove(&self.run_id);
        }
        if let Ok(mut sessions) = self.registry.sessions.lock() {
            sessions.remove(&self.session_id);
        }
        if let Ok(mut finished) = self.registry.finished.lock() {
            finished.insert(
                self.run_id.clone(),
                self.agent_id.clone(),
                self.session_id.clone(),
                status,
            );
        }
        if let Ok(mut last) = self.registry.last_agent_run.lock() {
            last.insert(self.agent_id.clone(), self.run_id.clone());
        }
    }
}

impl RunRegistry {
    /// 登记运行并占用会话；会话已被占用时返回 `conflict`。
    pub fn register(
        &self,
        agent_id: &AgentId,
        session_id: &SessionId,
    ) -> Result<RunHandleParts, Error> {
        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if !sessions.insert(session_id.clone()) {
                return Err(Error::new(
                    ErrorCode::Conflict,
                    format!("session {session_id} already has a running agent"),
                ));
            }
        }
        let run_id = new_run_id();
        let (cancel, _) = watch::channel(false);
        let status = Arc::new(Mutex::new(RunStatus::Pending));
        self.runs
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(
                run_id.clone(),
                RunHandle {
                    agent_id: agent_id.clone(),
                    session_id: session_id.clone(),
                    cancel: cancel.clone(),
                    status: Arc::clone(&status),
                },
            );
        Ok((run_id, cancel, status))
    }

    /// 构造登记凭证。
    pub fn attach(
        self: &Arc<Self>,
        agent_id: AgentId,
        run_id: RunId,
        session_id: SessionId,
        cancel: watch::Sender<bool>,
        status: Arc<Mutex<RunStatus>>,
    ) -> RunRegistration {
        RunRegistration {
            run_id,
            agent_id,
            session_id,
            signal: cancel.subscribe(),
            status,
            registry: Arc::clone(self),
        }
    }

    /// 按运行 ID 取消。
    pub fn cancel_run(&self, run_id: &RunId) -> Result<RunStatus, Error> {
        {
            let runs = self
                .runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(handle) = runs.get(run_id) {
                let _ = handle.cancel.send(true);
                return Ok(*handle
                    .status
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()));
            }
        }
        self.finished
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(run_id)
            .map(|(_, _, status)| *status)
            .ok_or_else(|| Error::new(ErrorCode::NotFound, format!("run not found: {run_id}")))
    }

    /// 按 Agent 取消其当前运行；无活动运行时返回最近一次运行的终态。
    pub fn cancel_agent(&self, agent_id: &AgentId) -> Result<RunStatus, Error> {
        {
            let runs = self
                .runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(handle) = runs.values().find(|handle| &handle.agent_id == agent_id) {
                let _ = handle.cancel.send(true);
                return Ok(*handle
                    .status
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()));
            }
        }
        let last_run = self
            .last_agent_run
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(agent_id)
            .cloned()
            .ok_or_else(|| {
                Error::new(ErrorCode::NotFound, format!("no running agent: {agent_id}"))
            })?;
        self.finished
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&last_run)
            .map(|(_, _, status)| *status)
            .ok_or_else(|| Error::new(ErrorCode::NotFound, format!("no running agent: {agent_id}")))
    }

    /// 返回某运行所属的会话 ID（活动或已结束）；不存在返回 `None`。
    pub fn session_of_run(&self, run_id: &RunId) -> Option<SessionId> {
        {
            let runs = self
                .runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(handle) = runs.get(run_id) {
                return Some(handle.session_id.clone());
            }
        }
        self.finished
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(run_id)
            .map(|(_, session_id, _)| session_id.clone())
    }

    /// 返回某 Agent 最近一次运行的 ID；无记录返回 `None`。
    pub fn last_run_for_agent(&self, agent_id: &AgentId) -> Option<RunId> {
        self.last_agent_run
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(agent_id)
            .cloned()
    }

    /// 登记审批单并挂起运行，返回等待决策的接收端。
    pub fn suspend(
        &self,
        run_id: &RunId,
        ticket: ApprovalTicket,
    ) -> oneshot::Receiver<ApprovalDecision> {
        let (sender, receiver) = oneshot::channel();
        let approval_id = ticket.id.clone();
        self.approvals
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(approval_id.clone(), ticket);
        self.suspended
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(
                run_id.clone(),
                Suspension::Approval {
                    approval_id,
                    sender,
                },
            );
        receiver
    }

    /// 解决一条审批单并唤醒挂起的运行。
    ///
    /// 未知审批单返回 `not_found`，已决审批单返回 `conflict`。
    pub fn resolve_approval(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<ApprovalTicket, Error> {
        let ticket = {
            let mut approvals = self
                .approvals
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let Some(ticket) = approvals.get_mut(approval_id) else {
                return Err(Error::new(
                    ErrorCode::NotFound,
                    format!("approval not found: {approval_id}"),
                ));
            };
            if ticket.status != ApprovalStatus::Pending {
                return Err(Error::new(
                    ErrorCode::Conflict,
                    format!("approval already resolved: {approval_id}"),
                ));
            }
            ticket.status = match &decision {
                ApprovalDecision::Approve { .. } => ApprovalStatus::Approved,
                ApprovalDecision::Reject { .. } => ApprovalStatus::Rejected,
            };
            ticket.resolved_at = Some(now_rfc3339());
            let resolved = ticket.clone();
            if approvals.len() > APPROVALS_CAPACITY {
                let oldest = approvals
                    .iter()
                    .filter(|(_, ticket)| ticket.status != ApprovalStatus::Pending)
                    .min_by(|left, right| left.1.created_at.cmp(&right.1.created_at))
                    .map(|(id, _)| id.clone());
                if let Some(oldest) = oldest {
                    approvals.remove(&oldest);
                }
            }
            resolved
        };

        let suspension = self
            .suspended
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&ticket.run_id);
        match suspension {
            Some(Suspension::Approval {
                approval_id: current,
                sender,
            }) if current == approval_id => {
                let _ = sender.send(decision);
            }
            Some(other) => {
                // 槽位被其它挂起类型占用（理论上不会发生）：原样放回。
                self.suspended
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .insert(ticket.run_id.clone(), other);
            }
            None => {}
        }
        Ok(ticket)
    }

    /// 返回待审批单；`tenant` 为 `None` 时不过滤，按创建时间升序。
    pub fn pending_approvals(&self, tenant: Option<&TenantId>) -> Vec<ApprovalTicket> {
        let mut pending: Vec<ApprovalTicket> = self
            .approvals
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .filter(|ticket| ticket.status == ApprovalStatus::Pending)
            .filter(|ticket| tenant.is_none_or(|target| &ticket.tenant_id == target))
            .cloned()
            .collect();
        pending.sort_by(|left, right| left.created_at.cmp(&right.created_at));
        pending
    }

    /// 关闭时把所有在途审批挂起按拒绝处理，返回处理的挂起数量。
    pub fn deny_all_suspended(&self, reason: &str) -> usize {
        let approvals: Vec<(String, oneshot::Sender<ApprovalDecision>)> = {
            let mut suspended = self
                .suspended
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let run_ids: Vec<RunId> = suspended
                .iter()
                .filter(|(_, suspension)| matches!(suspension, Suspension::Approval { .. }))
                .map(|(run_id, _)| run_id.clone())
                .collect();
            run_ids
                .into_iter()
                .filter_map(|run_id| match suspended.remove(&run_id) {
                    Some(Suspension::Approval {
                        approval_id,
                        sender,
                    }) => Some((approval_id, sender)),
                    other => {
                        if let Some(other) = other {
                            suspended.insert(run_id, other);
                        }
                        None
                    }
                })
                .collect()
        };
        let handled = approvals.len();
        if handled == 0 {
            return 0;
        }
        let now = now_rfc3339();
        {
            let mut tickets = self
                .approvals
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            for (approval_id, _) in &approvals {
                if let Some(ticket) = tickets.get_mut(approval_id) {
                    if ticket.status == ApprovalStatus::Pending {
                        ticket.status = ApprovalStatus::Rejected;
                        ticket.resolved_at = Some(now.clone());
                    }
                }
            }
        }
        for (_, sender) in approvals {
            let _ = sender.send(ApprovalDecision::Reject {
                reason: reason.to_owned(),
            });
        }
        handled
    }

    /// 登记问题单并挂起运行，返回等待回答的接收端。
    pub fn suspend_question(
        &self,
        run_id: &RunId,
        ticket: QuestionTicket,
    ) -> oneshot::Receiver<QuestionDecision> {
        let (sender, receiver) = oneshot::channel();
        let question_id = ticket.id.clone();
        self.questions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(question_id.clone(), ticket);
        self.suspended
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(
                run_id.clone(),
                Suspension::Question {
                    question_id,
                    sender,
                },
            );
        receiver
    }

    /// 登记带阻塞超时的问题单并挂起运行（超时到期由 runner 以 `ASK_TIMED_OUT` 失败）。
    pub fn suspend_question_with_timeout(
        &self,
        run_id: &RunId,
        ticket: QuestionTicket,
        timeout_ms: u64,
    ) -> oneshot::Receiver<QuestionDecision> {
        let question_id = ticket.id.clone();
        let receiver = self.suspend_question(run_id, ticket);
        self.question_timeouts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(
                question_id,
                QuestionTimeoutEntry {
                    deadline: Instant::now() + Duration::from_millis(timeout_ms),
                    timeout_ms,
                    held: false,
                },
            );
        receiver
    }

    /// 观察阻塞提问的倒计时；问题不存在或已结束时返回 `None`。
    pub fn question_timeout(&self, question_id: &str) -> Option<QuestionTimeoutView> {
        let timeouts = self
            .question_timeouts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        timeouts.get(question_id).map(|entry| {
            if entry.held {
                QuestionTimeoutView {
                    remaining_ms: None,
                    held: true,
                }
            } else {
                let remaining = entry.deadline.saturating_duration_since(Instant::now());
                QuestionTimeoutView {
                    remaining_ms: Some(u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX)),
                    held: false,
                }
            }
        })
    }

    /// 阻塞提问的配置时长（毫秒）；未知或已结束返回 `None`。
    pub fn question_timeout_ms(&self, question_id: &str) -> Option<u64> {
        self.question_timeouts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(question_id)
            .map(|entry| entry.timeout_ms)
    }

    /// 是否已永久取消本次超时。
    pub fn question_timeout_held(&self, question_id: &str) -> bool {
        self.question_timeouts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(question_id)
            .is_some_and(|entry| entry.held)
    }

    /// 永久取消指定待回答问题的超时倒计时；问题不存在或已结束返回 `false`。
    pub fn hold_question_timeout(&self, question_id: &str) -> bool {
        let mut timeouts = self
            .question_timeouts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match timeouts.get_mut(question_id) {
            Some(entry) => {
                entry.held = true;
                true
            }
            None => false,
        }
    }

    /// 解决一条问题单并唤醒挂起的运行。
    ///
    /// 未知问题单返回 `not_found`，已决问题单返回 `conflict`。
    pub fn resolve_question(
        &self,
        question_id: &str,
        decision: QuestionDecision,
    ) -> Result<QuestionTicket, Error> {
        let ticket = {
            let mut questions = self
                .questions
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let Some(ticket) = questions.get_mut(question_id) else {
                return Err(Error::new(
                    ErrorCode::NotFound,
                    format!("question not found: {question_id}"),
                ));
            };
            if ticket.status != QuestionStatus::Pending {
                return Err(Error::new(
                    ErrorCode::Conflict,
                    format!("question already resolved: {question_id}"),
                ));
            }
            ticket.status = match &decision {
                QuestionDecision::Answer(_) => QuestionStatus::Answered,
                QuestionDecision::Skip { .. } => QuestionStatus::Skipped,
            };
            ticket.resolved_at = Some(now_rfc3339());
            let resolved = ticket.clone();
            if questions.len() > QUESTIONS_CAPACITY {
                let oldest = questions
                    .iter()
                    .filter(|(_, ticket)| ticket.status != QuestionStatus::Pending)
                    .min_by(|left, right| left.1.created_at.cmp(&right.1.created_at))
                    .map(|(id, _)| id.clone());
                if let Some(oldest) = oldest {
                    questions.remove(&oldest);
                }
            }
            resolved
        };
        self.question_timeouts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(question_id);

        let suspension = self
            .suspended
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&ticket.run_id);
        match suspension {
            Some(Suspension::Question {
                question_id: current,
                sender,
            }) if current == question_id => {
                let _ = sender.send(decision);
            }
            Some(other) => {
                // 槽位被其它挂起类型占用（理论上不会发生）：原样放回。
                self.suspended
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .insert(ticket.run_id.clone(), other);
            }
            None => {}
        }
        Ok(ticket)
    }

    /// 返回待回答问题单；`tenant` 为 `None` 时不过滤，按创建时间升序。
    pub fn pending_questions(&self, tenant: Option<&TenantId>) -> Vec<QuestionTicket> {
        let mut pending: Vec<QuestionTicket> = self
            .questions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .filter(|ticket| ticket.status == QuestionStatus::Pending)
            .filter(|ticket| tenant.is_none_or(|target| &ticket.tenant_id == target))
            .cloned()
            .collect();
        pending.sort_by(|left, right| left.created_at.cmp(&right.created_at));
        pending
    }

    /// 关闭时把所有在途提问按跳过处理，返回处理的挂起数量。
    pub fn skip_all_questions(&self, reason: &str) -> usize {
        let questions: Vec<(String, oneshot::Sender<QuestionDecision>)> = {
            let mut suspended = self
                .suspended
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let run_ids: Vec<RunId> = suspended
                .iter()
                .filter(|(_, suspension)| matches!(suspension, Suspension::Question { .. }))
                .map(|(run_id, _)| run_id.clone())
                .collect();
            run_ids
                .into_iter()
                .filter_map(|run_id| match suspended.remove(&run_id) {
                    Some(Suspension::Question {
                        question_id,
                        sender,
                    }) => Some((question_id, sender)),
                    other => {
                        if let Some(other) = other {
                            suspended.insert(run_id, other);
                        }
                        None
                    }
                })
                .collect()
        };
        let handled = questions.len();
        if handled == 0 {
            return 0;
        }
        let now = now_rfc3339();
        {
            let mut tickets = self
                .questions
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let mut timeouts = self
                .question_timeouts
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            for (question_id, _) in &questions {
                if let Some(ticket) = tickets.get_mut(question_id) {
                    if ticket.status == QuestionStatus::Pending {
                        ticket.status = QuestionStatus::Skipped;
                        ticket.resolved_at = Some(now.clone());
                    }
                }
                timeouts.remove(question_id);
            }
        }
        for (_, sender) in questions {
            let _ = sender.send(QuestionDecision::Skip {
                reason: reason.to_owned(),
            });
        }
        handled
    }

    /// 当前运行数量。
    pub fn len(&self) -> usize {
        self.runs.lock().map(|runs| runs.len()).unwrap_or(0)
    }

    /// 是否没有运行。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 生成单进程唯一的运行 ID。
pub fn new_run_id() -> RunId {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    RunId::parse(format!("run-{millis}-{counter}")).expect("generated run id is valid")
}

/// 生成单进程唯一的审批单 ID。
pub fn new_approval_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("apv-{millis}-{counter}")
}

/// 生成单进程唯一的问题单 ID。
pub fn new_question_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("qst-{millis}-{counter}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent() -> AgentId {
        AgentId::parse("agent-1").expect("valid")
    }

    fn session(index: usize) -> SessionId {
        SessionId::parse(format!("sess-{index}")).expect("valid")
    }

    /// 登记并立即结束一次运行，返回其运行 ID。
    fn finish_one(registry: &Arc<RunRegistry>, index: usize) -> RunId {
        let agent = agent();
        let session = session(index);
        let (run_id, cancel, status) = registry.register(&agent, &session).expect("register");
        let registration = registry.attach(agent, run_id.clone(), session, cancel, status);
        drop(registration);
        run_id
    }

    #[test]
    fn finished_runs_keep_latest_1024() {
        let registry = Arc::new(RunRegistry::default());
        let run_ids: Vec<RunId> = (0..1100)
            .map(|index| finish_one(&registry, index))
            .collect();

        let evicted = 1100 - FINISHED_CAPACITY;
        for run_id in &run_ids[..evicted] {
            assert!(
                registry.cancel_run(run_id).is_err(),
                "最旧的运行应被淘汰: {run_id}"
            );
        }
        for run_id in &run_ids[evicted..] {
            assert!(
                registry.cancel_run(run_id).is_ok(),
                "最新的运行应被保留: {run_id}"
            );
        }
    }

    #[test]
    fn finished_run_reports_terminal_status() {
        let registry = Arc::new(RunRegistry::default());
        let agent = agent();
        let session = session(0);
        let (run_id, cancel, status) = registry.register(&agent, &session).expect("register");
        {
            let registration =
                registry.attach(agent.clone(), run_id.clone(), session, cancel, status);
            registration.set_status(RunStatus::Completed);
        }

        assert_eq!(
            registry.cancel_run(&run_id).expect("by run"),
            RunStatus::Completed
        );
        assert_eq!(
            registry.cancel_agent(&agent).expect("by agent"),
            RunStatus::Completed
        );
        assert!(registry.is_empty());
    }

    fn ticket(run_id: &RunId, tenant: &str, tool: &str) -> ApprovalTicket {
        ApprovalTicket {
            id: new_approval_id(),
            run_id: run_id.clone(),
            session_id: Some(session(0)),
            tenant_id: TenantId::parse(tenant).expect("tenant"),
            tool_name: tool.to_owned(),
            arguments: serde_json::json!({"path": "/tmp/a"}),
            policy: "approve".to_owned(),
            created_at: now_rfc3339(),
            status: ApprovalStatus::Pending,
            resolved_at: None,
        }
    }

    #[test]
    fn suspend_then_resolve_wakes_receiver() {
        let registry = RunRegistry::default();
        let run_id = new_run_id();
        let ticket = ticket(&run_id, "default", "read_file");
        let approval_id = ticket.id.clone();
        let mut receiver = registry.suspend(&run_id, ticket);

        assert_eq!(registry.pending_approvals(None).len(), 1);
        let resolved = registry
            .resolve_approval(&approval_id, ApprovalDecision::Approve { arguments: None })
            .expect("resolve");
        assert_eq!(resolved.status, ApprovalStatus::Approved);
        assert!(matches!(
            receiver.try_recv(),
            Ok(ApprovalDecision::Approve { .. })
        ));
        assert!(registry.pending_approvals(None).is_empty());
        assert_eq!(
            registry
                .resolve_approval(
                    &approval_id,
                    ApprovalDecision::Reject {
                        reason: "again".to_owned()
                    }
                )
                .expect_err("duplicate")
                .code(),
            ErrorCode::Conflict
        );
    }

    #[test]
    fn pending_filters_by_tenant() {
        let registry = RunRegistry::default();
        let run_a = new_run_id();
        let run_b = new_run_id();
        registry.suspend(&run_a, ticket(&run_a, "tenant-a", "read_file"));
        registry.suspend(&run_b, ticket(&run_b, "tenant-b", "clock"));

        assert_eq!(registry.pending_approvals(None).len(), 2);
        let tenant_a = TenantId::parse("tenant-a").expect("tenant");
        let pending = registry.pending_approvals(Some(&tenant_a));
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].tool_name, "read_file");
    }

    #[test]
    fn deny_all_suspended_rejects_everything() {
        let registry = RunRegistry::default();
        let run_id = new_run_id();
        let ticket = ticket(&run_id, "default", "clock");
        let approval_id = ticket.id.clone();
        let mut receiver = registry.suspend(&run_id, ticket);

        assert_eq!(registry.deny_all_suspended("shutting down"), 1);
        assert!(matches!(
            receiver.try_recv(),
            Ok(ApprovalDecision::Reject { .. })
        ));
        assert!(registry.pending_approvals(None).is_empty());
        assert_eq!(
            registry
                .resolve_approval(&approval_id, ApprovalDecision::Approve { arguments: None })
                .expect_err("already rejected")
                .code(),
            ErrorCode::Conflict
        );
    }

    #[test]
    fn dropping_registration_clears_pending_approval() {
        let registry = Arc::new(RunRegistry::default());
        let agent = agent();
        let session = session(0);
        let (run_id, cancel, status) = registry.register(&agent, &session).expect("register");
        let registration = registry.attach(agent, run_id.clone(), session, cancel, status);
        let mut receiver = registry.suspend(&run_id, ticket(&run_id, "default", "clock"));

        drop(registration);
        assert!(registry.pending_approvals(None).is_empty());
        assert!(receiver.try_recv().is_err());
    }

    fn question_ticket(run_id: &RunId, tenant: &str) -> QuestionTicket {
        QuestionTicket {
            id: new_question_id(),
            run_id: run_id.clone(),
            session_id: Some(session(0)),
            tenant_id: TenantId::parse(tenant).expect("tenant"),
            questions: vec![dsh_types::QuestionItem {
                id: "q1".to_owned(),
                question: "继续执行？".to_owned(),
                header: None,
                options: None,
                multi_select: false,
            }],
            created_at: now_rfc3339(),
            status: QuestionStatus::Pending,
            resolved_at: None,
        }
    }

    #[test]
    fn validate_question_timeout_enforces_platform_range() {
        assert_eq!(
            validate_question_timeout(Duration::from_millis(1)).expect("min"),
            1
        );
        assert_eq!(
            validate_question_timeout(Duration::from_millis(MAX_QUESTION_TIMEOUT_MS)).expect("max"),
            MAX_QUESTION_TIMEOUT_MS
        );
        assert_eq!(
            validate_question_timeout(Duration::from_millis(MAX_QUESTION_TIMEOUT_MS + 1))
                .expect_err("too large")
                .message(),
            "BAD_TIMEOUT: timeout must fit a positive platform timer"
        );
        assert!(
            validate_question_timeout(Duration::ZERO)
                .expect_err("zero")
                .message()
                .starts_with("BAD_TIMEOUT")
        );
    }

    #[test]
    fn question_timeout_hold_watch_and_cleanup() {
        let registry = RunRegistry::default();
        let run_id = new_run_id();
        let ticket = question_ticket(&run_id, "default");
        let question_id = ticket.id.clone();
        let _receiver = registry.suspend_question_with_timeout(&run_id, ticket, 5_000);

        let view = registry.question_timeout(&question_id).expect("view");
        assert!(!view.held);
        let remaining = view.remaining_ms.expect("remaining");
        assert!(remaining <= 5_000, "remaining: {remaining}");
        assert_eq!(registry.question_timeout_ms(&question_id), Some(5_000));

        assert!(registry.hold_question_timeout(&question_id));
        assert!(registry.question_timeout_held(&question_id));
        let held = registry.question_timeout(&question_id).expect("view");
        assert!(held.held);
        assert!(held.remaining_ms.is_none());

        registry
            .resolve_question(
                &question_id,
                QuestionDecision::Skip {
                    reason: "skip".to_owned(),
                },
            )
            .expect("resolve");
        assert!(registry.question_timeout(&question_id).is_none());
        assert!(!registry.hold_question_timeout(&question_id));
        assert!(registry.question_timeout("missing").is_none());
    }

    #[test]
    fn dropping_registration_clears_question_timeout() {
        let registry = Arc::new(RunRegistry::default());
        let agent = agent();
        let session = session(0);
        let (run_id, cancel, status) = registry.register(&agent, &session).expect("register");
        let registration = registry.attach(agent, run_id.clone(), session, cancel, status);
        let ticket = question_ticket(&run_id, "default");
        let question_id = ticket.id.clone();
        let _receiver = registry.suspend_question_with_timeout(&run_id, ticket, 5_000);

        drop(registration);
        assert!(registry.question_timeout(&question_id).is_none());
        assert!(!registry.hold_question_timeout(&question_id));
    }

    #[test]
    fn suspend_question_then_answer_wakes_receiver() {
        let registry = RunRegistry::default();
        let run_id = new_run_id();
        let ticket = question_ticket(&run_id, "default");
        let question_id = ticket.id.clone();
        let mut receiver = registry.suspend_question(&run_id, ticket);

        assert_eq!(registry.pending_questions(None).len(), 1);
        let resolved = registry
            .resolve_question(
                &question_id,
                QuestionDecision::Answer(vec![dsh_types::QuestionAnswer {
                    id: "q1".to_owned(),
                    selected: vec!["是".to_owned()],
                    custom: None,
                }]),
            )
            .expect("resolve");
        assert_eq!(resolved.status, QuestionStatus::Answered);
        assert!(matches!(
            receiver.try_recv(),
            Ok(QuestionDecision::Answer(answers)) if answers.len() == 1
        ));
        assert!(registry.pending_questions(None).is_empty());
        assert_eq!(
            registry
                .resolve_question(
                    &question_id,
                    QuestionDecision::Skip {
                        reason: "again".to_owned()
                    }
                )
                .expect_err("duplicate")
                .code(),
            ErrorCode::Conflict
        );
    }

    #[test]
    fn pending_questions_filter_by_tenant() {
        let registry = RunRegistry::default();
        let run_a = new_run_id();
        let run_b = new_run_id();
        registry.suspend_question(&run_a, question_ticket(&run_a, "tenant-a"));
        registry.suspend_question(&run_b, question_ticket(&run_b, "tenant-b"));

        assert_eq!(registry.pending_questions(None).len(), 2);
        let tenant_a = TenantId::parse("tenant-a").expect("tenant");
        let pending = registry.pending_questions(Some(&tenant_a));
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].tenant_id.as_str(), "tenant-a");
    }

    #[test]
    fn skip_all_questions_skips_pending_only() {
        let registry = RunRegistry::default();
        let run_id = new_run_id();
        let ticket = question_ticket(&run_id, "default");
        let question_id = ticket.id.clone();
        let mut receiver = registry.suspend_question(&run_id, ticket);

        assert_eq!(registry.skip_all_questions("shutting down"), 1);
        assert!(matches!(
            receiver.try_recv(),
            Ok(QuestionDecision::Skip { .. })
        ));
        assert!(registry.pending_questions(None).is_empty());
        assert_eq!(
            registry
                .resolve_question(
                    &question_id,
                    QuestionDecision::Skip {
                        reason: "late".to_owned()
                    }
                )
                .expect_err("already skipped")
                .code(),
            ErrorCode::Conflict
        );
    }

    #[test]
    fn deny_all_suspended_leaves_questions_untouched() {
        let registry = RunRegistry::default();
        let approval_run = new_run_id();
        let question_run = new_run_id();
        registry.suspend(&approval_run, ticket(&approval_run, "default", "read_file"));
        let mut question_receiver =
            registry.suspend_question(&question_run, question_ticket(&question_run, "default"));

        assert_eq!(registry.deny_all_suspended("shutting down"), 1);
        assert_eq!(registry.pending_questions(None).len(), 1);
        assert!(question_receiver.try_recv().is_err());
    }

    #[test]
    fn dropping_registration_clears_pending_question() {
        let registry = Arc::new(RunRegistry::default());
        let agent = agent();
        let session = session(0);
        let (run_id, cancel, status) = registry.register(&agent, &session).expect("register");
        let registration = registry.attach(agent, run_id.clone(), session, cancel, status);
        let mut receiver = registry.suspend_question(&run_id, question_ticket(&run_id, "default"));

        drop(registration);
        assert!(registry.pending_questions(None).is_empty());
        assert!(receiver.try_recv().is_err());
    }
}
