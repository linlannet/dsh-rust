//! 宿主崩溃后的退避重启监督器。
//!
//! 监控任务周期性检查宿主进程存活；发现退出后按 [`BackoffPolicy`] 退避重连，
//! 连续失败达到上限即停止，避免无限拉起。重启成功后由
//! [`PluginHostService::reconnect_with`] 完成握手与状态对账。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::lifecycle::PluginHostService;
use crate::transport::HostConfig;

/// 首次退避间隔（1s）。
pub const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_secs(1);
/// 退避上限（30s）。
pub const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(30);
/// 连续失败上限。
pub const DEFAULT_MAX_ATTEMPTS: u32 = 5;
/// 存活检查间隔。
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// 退避策略：`initial × 2^attempt`，不超过 `max`，失败 `max_attempts` 次后放弃。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackoffPolicy {
    /// 首次退避间隔。
    pub initial: Duration,
    /// 单次退避上限。
    pub max: Duration,
    /// 连续失败上限。
    pub max_attempts: u32,
}

impl Default for BackoffPolicy {
    fn default() -> Self {
        Self {
            initial: DEFAULT_INITIAL_BACKOFF,
            max: DEFAULT_MAX_BACKOFF,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
        }
    }
}

impl BackoffPolicy {
    /// 第 `attempt` 次重试（从 0 起）的等待时长。
    pub fn delay(&self, attempt: u32) -> Duration {
        // 指数因子封顶，避免左移溢出。
        let factor = 1u32 << attempt.min(16);
        let millis = self
            .initial
            .as_millis()
            .saturating_mul(u128::from(factor))
            .min(self.max.as_millis());
        Duration::from_millis(millis as u64)
    }

    /// 在已失败 `failures` 次后是否还应继续重试。
    pub fn should_retry(&self, failures: u32) -> bool {
        failures < self.max_attempts
    }
}

/// 宿主监督器：持有服务与重启配置，后台监控进程存活。
pub struct PluginHostSupervisor {
    service: Arc<PluginHostService>,
    host: Mutex<HostConfig>,
    policy: BackoffPolicy,
    poll: Duration,
    restarts: AtomicUsize,
    stopped: AtomicBool,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl PluginHostSupervisor {
    /// 构造监督器（不启动监控）。
    pub fn new(
        service: Arc<PluginHostService>,
        host: HostConfig,
        policy: BackoffPolicy,
        poll: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            service,
            host: Mutex::new(host),
            policy,
            poll,
            restarts: AtomicUsize::new(0),
            stopped: AtomicBool::new(false),
            handle: Mutex::new(None),
        })
    }

    /// 启动后台监控任务，返回自身句柄。
    pub async fn start(self: &Arc<Self>) -> Arc<Self> {
        let weak = Arc::downgrade(self);
        let poll = self.poll;
        let handle = tokio::spawn(async move {
            loop {
                tokio::time::sleep(poll).await;
                let Some(supervisor) = weak.upgrade() else {
                    return;
                };
                supervisor.check_and_restart().await;
            }
        });
        *self.handle.lock().await = Some(handle);
        Arc::clone(self)
    }

    /// 替换重启使用的宿主配置（测试与动态切换用）。
    pub async fn set_host(&self, host: HostConfig) {
        *self.host.lock().await = host;
    }

    /// 已成功重启次数。
    pub fn restarts(&self) -> usize {
        self.restarts.load(Ordering::SeqCst)
    }

    /// 是否因连续失败已停止重试。
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// 停止监控任务。
    pub async fn shutdown(&self) {
        if let Some(handle) = self.handle.lock().await.take() {
            handle.abort();
        }
    }

    /// 一次存活检查；进程已退出则按退避重连。
    async fn check_and_restart(&self) {
        if self.stopped.load(Ordering::SeqCst) || self.service.is_alive().await {
            return;
        }
        tracing::warn!(target: "dsh_plugin_host", "plugin host exited; scheduling restart");
        let mut failures = 0u32;
        loop {
            if !self.policy.should_retry(failures) {
                tracing::error!(
                    target: "dsh_plugin_host",
                    attempts = failures,
                    "plugin host restart gave up after consecutive failures"
                );
                self.stopped.store(true, Ordering::SeqCst);
                return;
            }
            tokio::time::sleep(self.policy.delay(failures)).await;
            let host = self.host.lock().await.clone();
            match self.service.reconnect_with(&host).await {
                Ok(()) => {
                    let count = self.restarts.fetch_add(1, Ordering::SeqCst) + 1;
                    tracing::info!(target: "dsh_plugin_host", restarts = count, "plugin host restarted");
                    return;
                }
                Err(error) => {
                    failures = failures.saturating_add(1);
                    tracing::warn!(
                        target: "dsh_plugin_host",
                        attempt = failures,
                        "plugin host restart failed: {error}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_doubles_and_caps_at_max() {
        let policy = BackoffPolicy::default();
        assert_eq!(policy.delay(0), Duration::from_secs(1));
        assert_eq!(policy.delay(1), Duration::from_secs(2));
        assert_eq!(policy.delay(2), Duration::from_secs(4));
        assert_eq!(policy.delay(3), Duration::from_secs(8));
        assert_eq!(policy.delay(4), Duration::from_secs(16));
        assert_eq!(policy.delay(5), Duration::from_secs(30), "上限 30s");
        assert_eq!(policy.delay(20), Duration::from_secs(30), "不得溢出");
    }

    #[test]
    fn retries_stop_after_max_attempts() {
        let policy = BackoffPolicy::default();
        assert!(policy.should_retry(0));
        assert!(policy.should_retry(4));
        assert!(!policy.should_retry(5));
        assert!(!policy.should_retry(6));
    }
}
