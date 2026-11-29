//! 运行注册、取消广播与会话占用。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use dsh_domain::RunStatus;
use dsh_types::{
    AgentId, ApprovalDecision, ApprovalStatus, ApprovalTicket, Error, ErrorCode, RunId, SessionId,
    TenantId, now_rfc3339,
};
use tokio::sync::{oneshot, watch};

/// 已结束运行的留存上限。
const FINISHED_CAPACITY: usize = 1024;
/// 已决审批单的留存上限。
const APPROVALS_CAPACITY: usize = 1024;

/// 挂起槽：等待人工审批的运行。
struct Suspension {
    approval_id: String,
    sender: oneshot::Sender<ApprovalDecision>,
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
    /// 等待审批的运行。
    suspended: Mutex<HashMap<RunId, Suspension>>,
    /// 审批单表（含已决记录）。
    approvals: Mutex<HashMap<String, ApprovalTicket>>,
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
        // 清理该运行的挂起槽与待决审批单，避免超时/取消后残留。
        let approval_id = self
            .registry
            .suspended
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&self.run_id)
            .map(|suspension| suspension.approval_id);
        if let Some(approval_id) = approval_id {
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
                Suspension {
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
            .remove(&ticket.run_id)
            .filter(|suspension| suspension.approval_id == approval_id);
        if let Some(suspension) = suspension {
            let _ = suspension.sender.send(decision);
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

    /// 关闭时把所有在途挂起按拒绝处理，返回处理的挂起数量。
    pub fn deny_all_suspended(&self, reason: &str) -> usize {
        let suspended: Vec<(RunId, Suspension)> = self
            .suspended
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .drain()
            .collect();
        let handled = suspended.len();
        if handled == 0 {
            return 0;
        }
        let now = now_rfc3339();
        {
            let mut approvals = self
                .approvals
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            for (_, suspension) in &suspended {
                if let Some(ticket) = approvals.get_mut(&suspension.approval_id) {
                    if ticket.status == ApprovalStatus::Pending {
                        ticket.status = ApprovalStatus::Rejected;
                        ticket.resolved_at = Some(now.clone());
                    }
                }
            }
        }
        for (_, suspension) in suspended {
            let _ = suspension.sender.send(ApprovalDecision::Reject {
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
}
