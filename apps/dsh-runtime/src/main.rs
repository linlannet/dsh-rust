//! dsh-runtime：HTTP + ReAct 最小闭环入口。

mod cli;
mod config;

use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use config::{Config, ModelChoice};
use dsh_case::{
    AgentService, ConnectorAccounts, ModelRuntime, RunRegistry, RunnerConfig, ToolPolicyRuntime,
    ToolRegistry,
};
use dsh_domain::{
    ConnectorAccountService, ModelChannel, ModelFactory, ModelPort, ModelStore, Tool,
};
use dsh_http::{AppState, AuthConfig};
use dsh_infra::{
    AskUserQuestionTool, ClockTool, FakeScript, HttpModelDiscovery, JsonModelStore,
    ReadFileSandbox, ReadFileTool, RuntimeModelFactory, StorageRegistry,
};
use dsh_plugin_host::{
    BackoffPolicy, DEFAULT_HOOK_TIMEOUT, DEFAULT_POLL_INTERVAL, HostConfig, PluginHook,
    PluginHostConfig, PluginHostService, PluginHostSupervisor, PromptSet,
};
use dsh_types::CONTRACT_VERSION;

/// 关闭时等待宿主退出的宽限期。
const PLUGIN_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// 同步入口：先解析 CLI（`--version`/`--help` 立即退出、不建运行时），
/// 再用 `--bind`/`--api-key`/`--data-dir` 覆盖环境变量，最后启动异步运行时。
fn main() {
    let action = match cli::parse(std::env::args()) {
        Ok(action) => action,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let overrides = match action {
        cli::CliAction::PrintVersion => {
            println!("{}", cli::version_line());
            std::process::exit(0);
        }
        cli::CliAction::PrintHelp => {
            println!("{}", cli::help_text());
            std::process::exit(0);
        }
        cli::CliAction::Run(overrides) => overrides,
    };

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("创建运行时失败：{error}");
            std::process::exit(1);
        }
    };
    // 运行时错误统一以非零码退出，并把中文原因打到 stderr（sidecar 契约 A12）。
    let exit_code = match runtime.block_on(run(overrides)) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            1
        }
    };
    std::process::exit(exit_code);
}

/// 异步启动主体，返回 `Err(中文原因)` 时由 [`main`] 以退出码 1 退出。
async fn run(overrides: cli::Overrides) -> Result<(), String> {
    tracing_subscriber::fmt()
        // 日志强制走 stderr：stdout 预留给 sidecar 的就绪信号行（契约要求其为首行）。
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env_with(overrides.to_config())
        .map_err(|error| format!("配置无效：{error}"))?;

    // 运行期模型：优先加载 models.json，缺失时用启动环境生成首个渠道并落盘。
    let factory: Arc<dyn ModelFactory> = Arc::new(RuntimeModelFactory::new(FakeScript::parse(
        &config.fake_script,
    )));
    let store: Arc<dyn ModelStore> = Arc::new(JsonModelStore::new(config.models_file.clone()));
    let models = Arc::new(ModelRuntime::bootstrap(
        factory,
        store,
        seed_channels(&config),
    ));
    let discovery = Arc::new(
        HttpModelDiscovery::new().map_err(|error| format!("初始化模型发现失败：{error}"))?,
    );
    let model: Arc<dyn ModelPort> = models.clone();

    let sandbox = Arc::new(
        ReadFileSandbox::new(config.workspace_root.clone(), config.read_file_max_bytes)
            .map_err(|error| format!("初始化沙箱失败：{error}"))?,
    );
    let registry = ToolRegistry::default();
    registry.register(Arc::new(AskUserQuestionTool) as Arc<dyn Tool>);
    registry.register(Arc::new(dsh_infra::EchoTool) as Arc<dyn Tool>);
    registry.register(Arc::new(ClockTool) as Arc<dyn Tool>);
    registry.register(Arc::new(ReadFileTool::new(sandbox)) as Arc<dyn Tool>);
    let tools = Arc::new(registry);

    // 存储后端从注册表按 `DSH_STORE` 选择；未知名称在配置阶段已拒绝。
    let mut storage = StorageRegistry::default();
    storage.register(Arc::new(dsh_infra::MemoryBackend));
    storage.register(Arc::new(dsh_infra::SqliteBackend::new(
        config.db_path.clone(),
    )));
    let parts = storage
        .open(config.store_name())
        .map_err(|error| format!("初始化存储失败：{error}"))?;
    let sessions = parts.sessions;
    let events = parts.events;
    let maintenance = parts.maintenance;

    // 内置提示词段落（behavior:progress-updates）随插件段落一同注入模型请求。
    let prompts = Arc::new(PromptSet::with_builtin_defaults());

    // 插件宿主（可选）：启动失败只告警，服务继续以内置工具运行。
    let plugins = start_plugin_host(&config, Arc::clone(&tools), Arc::clone(&prompts)).await;

    // 连接器账号：注册表 + AES-256-GCM 令牌缓存（与 dsh-java 0.2.3 对齐）。
    let (connector_registry, connector_cache) =
        dsh_infra::build_connector_accounts(&config.connectors)
            .map_err(|error| format!("初始化连接器失败：{error}"))?;
    let connector_count = connector_registry.len();
    let connectors = Arc::new(ConnectorAccounts::new(Arc::new(
        ConnectorAccountService::new(connector_registry, connector_cache),
    )));

    let runs = Arc::new(RunRegistry::default());
    let policy = Arc::new(ToolPolicyRuntime::new(
        config.tool_policy.clone().unwrap_or_default(),
        config.approval_timeout,
        config.approval_on_timeout,
    ));
    let mut agent = AgentService::new(
        model,
        tools.clone(),
        sessions,
        events,
        runs,
        RunnerConfig {
            max_steps: config.max_steps,
            tool_timeout: config.tool_timeout,
            model_timeout: config.model_timeout,
        },
    )
    .with_tool_policy(Arc::clone(&policy))
    .with_prompt_source(prompts);
    if let Some((host, _)) = &plugins {
        agent = agent.with_tool_hook(Arc::new(PluginHook::new(
            host.client(),
            None,
            DEFAULT_HOOK_TIMEOUT,
        )));
    }
    let service = Arc::new(agent);

    let auth = AuthConfig::from_config(config.api_key.as_deref(), config.api_keys.as_deref())
        .with_keys_file(config.api_keys_file.clone())
        .map_err(|error| format!("配置无效：{error}"))?;
    let auth_enabled = auth.enabled();
    let auth_key_count = auth.len();
    let mut state = AppState::new(Arc::clone(&service))
        .with_stream_budget(config.stream_budget_bytes)
        .with_auth(auth)
        .with_default_tenant(config.default_tenant.clone())
        .with_cors_origins(config.cors_origins.clone())
        .with_compat_strict(config.compat_strict)
        .with_workspace_root(config.workspace_root.clone())
        .with_tool_policy(Arc::clone(&policy))
        .with_models(Arc::clone(&models), discovery)
        .with_connectors(Arc::clone(&connectors));
    if let Some((host, _)) = &plugins {
        state = state.with_plugins(Arc::clone(host), config.plugin_admin_token.clone());
    }
    let plugin_count = plugins
        .as_ref()
        .map(|(host, _)| host.list().len())
        .unwrap_or(0);

    let model_active = models.active_code();
    tracing::info!(
        bind = %config.bind_addr,
        model = config.model_name(),
        models_file = %config.models_file.display(),
        model_channels = models.list().len(),
        model_active = model_active.as_deref().unwrap_or("none"),
        store = config.store_name(),
        db = %config.db_label(),
        tools = tools.len(),
        stream_budget_bytes = config.stream_budget_bytes,
        plugin_host = config.plugin_host_label(),
        plugin_root = %config.plugin_root.display(),
        plugins = plugin_count,
        connectors = connector_count,
        connector_token_key_set = config.connectors.token_key.is_some(),
        plugin_require_signature = config.plugin_require_signature,
        plugin_enforce_permissions = config.plugin_enforce_permissions,
        plugin_instances = config.plugin_host_instances,
        plugin_container_mode = config.plugin_container_mode.as_str(),
        api_key_set = auth_enabled,
        api_key_count = auth_key_count,
        default_tenant = %config.default_tenant,
        desktop_compat = true,
        compat_strict = config.compat_strict,
        tool_policy_rules = policy.snapshot().rules.len(),
        approval_timeout_s = config.approval_timeout.as_secs(),
        event_retention_days = config.event_retention_days,
        event_archive_before_clean = config.event_archive_before_clean,
        event_archive_dir = %config.event_archive_dir.display(),
        contract = CONTRACT_VERSION,
        version = env!("CARGO_PKG_VERSION"),
        "dsh-runtime starting"
    );

    // 先绑定监听端口，再向 stdout 输出单行就绪信号：保证桌面读到 ready 时端口已可连接。
    let listener = tokio::net::TcpListener::bind(&config.bind_addr)
        .await
        .map_err(|error| format!("监听 {} 失败：{error}", config.bind_addr))?;
    let local_addr = listener
        .local_addr()
        .map_err(|error| format!("获取监听地址失败：{error}"))?;
    emit_ready(local_addr)?;

    spawn_event_maintenance(
        maintenance,
        config.event_retention_days,
        config.event_archive_before_clean,
        config.event_archive_dir.clone(),
    );

    let shutdown_service = Arc::clone(&service);
    let shutdown_host = plugins.as_ref().map(|(host, _)| Arc::clone(host));
    let shutdown_supervisor = plugins
        .as_ref()
        .map(|(_, supervisor)| Arc::clone(supervisor));
    let shutdown = async move {
        shutdown_signal().await;
        // 先停监督器，避免关闭过程中被重新拉起。
        if let Some(supervisor) = shutdown_supervisor {
            supervisor.shutdown().await;
        }
        // 停用插件 → 通知宿主退出 → 宽限期后强制结束。
        if let Some(host) = shutdown_host {
            if let Err(error) = host.shutdown_gracefully(PLUGIN_SHUTDOWN_GRACE).await {
                tracing::warn!("plugin host shutdown failed: {error}");
            }
        }
        // 在途挂起按 deny 处理，避免关闭时 run 卡死。
        let denied = shutdown_service
            .runs()
            .deny_all_suspended("service shutting down");
        if denied > 0 {
            tracing::info!(denied, "denied suspended approvals on shutdown");
        }
        let skipped = shutdown_service
            .runs()
            .skip_all_questions("service shutting down");
        if skipped > 0 {
            tracing::info!(skipped, "skipped pending questions on shutdown");
        }
        // 有限等待在途 run 结束，保证会话投影与事件在退出前写完
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while !shutdown_service.runs().is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let pending = shutdown_service.runs().len();
        if pending == 0 {
            tracing::info!("shutdown drain complete");
        } else {
            tracing::warn!(pending, "shutdown drain timed out");
        }
    };
    dsh_http::serve_with_listener(listener, state, shutdown)
        .await
        .map_err(|error| format!("服务运行失败：{error}"))?;
    Ok(())
}

/// 周期事件治理：启动后立即执行一次，之后每小时执行。
///
/// `retention_days = 0` 表示关闭（不删除、不归档）。归档失败只告警，不删除任何事件。
fn spawn_event_maintenance(
    maintenance: Option<Arc<dyn dsh_infra::EventMaintenance>>,
    retention_days: u64,
    archive_before_clean: bool,
    archive_dir: std::path::PathBuf,
) {
    if retention_days == 0 {
        return;
    }
    let Some(maintenance) = maintenance else {
        return;
    };
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(3_600));
        loop {
            ticker.tick().await;
            let cutoff = dsh_infra::cutoff_rfc3339(retention_days);
            let dir = archive_dir.clone();
            let worker = Arc::clone(&maintenance);
            let result = tokio::task::spawn_blocking(move || {
                let archive = if archive_before_clean {
                    Some(dir.as_path())
                } else {
                    None
                };
                worker.archive_and_cleanup(&cutoff, archive)
            })
            .await;
            match result {
                Ok(Ok(report)) => {
                    if report.matched > 0 {
                        tracing::info!(
                            matched = report.matched,
                            archived = report.archived,
                            deleted = report.deleted,
                            files = report.files,
                            "event archive/cleanup completed"
                        );
                    }
                }
                Ok(Err(error)) => tracing::warn!("event archive/cleanup failed: {error}"),
                Err(error) => tracing::warn!("event archive/cleanup task failed: {error}"),
            }
        }
    });
}

/// 向 stdout 输出单行就绪信号（sidecar 契约）。
///
/// tracing 日志默认走 stderr，因此 stdout 上的第一行业务输出即为本行，
/// 桌面可在 Managed 模式下用管道读取并据此跳过 HTTP 轮询。
fn emit_ready(addr: SocketAddr) -> Result<(), String> {
    let payload = serde_json::json!({
        "event": "ready",
        "host": addr.ip().to_string(),
        "port": addr.port(),
        "pid": std::process::id(),
        "version": env!("CARGO_PKG_VERSION"),
        "contract": CONTRACT_VERSION,
    });
    let mut stdout = std::io::stdout();
    writeln!(stdout, "{payload}").map_err(|error| format!("输出就绪信号失败：{error}"))?;
    stdout
        .flush()
        .map_err(|error| format!("刷新就绪信号失败：{error}"))?;
    Ok(())
}

/// 等待关闭信号：Unix 下同时监听 SIGINT 与 SIGTERM（桌面先 SIGTERM 优雅退出）；
/// 非 Unix 仅监听 Ctrl-C（控制台关闭已涵盖在内）。
#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("注册 SIGTERM 处理器失败");
    let ctrl_c = Box::pin(tokio::signal::ctrl_c());
    let term_recv = Box::pin(term.recv());
    tokio::select! {
        _ = term_recv => tracing::info!("收到关闭信号（SIGTERM）"),
        _ = ctrl_c => tracing::info!("收到关闭信号（SIGINT）"),
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("收到关闭信号");
}

/// 启动插件宿主与监督器；未配置命令返回 `None`，启动失败告警后同样返回 `None`。
async fn start_plugin_host(
    config: &Config,
    registry: Arc<ToolRegistry>,
    prompts: Arc<PromptSet>,
) -> Option<(Arc<PluginHostService>, Arc<PluginHostSupervisor>)> {
    let program = config.plugin_host_cmd.clone()?;
    let host = HostConfig {
        program,
        args: config.plugin_host_args.clone(),
        start_timeout: config.plugin_host_start_timeout,
    };
    let plugin_config = PluginHostConfig {
        plugin_root: config.plugin_root.clone(),
        tool_timeout: config.plugin_tool_timeout,
        require_signature: config.plugin_require_signature,
        verify_keys: config.plugin_verify_keys.clone(),
        enforce_permissions: config.plugin_enforce_permissions,
        instances: config.plugin_host_instances,
        container_mode: config.plugin_container_mode,
        ..Default::default()
    };
    let service = match PluginHostService::start(&host, registry, prompts, plugin_config).await {
        Ok(service) => Arc::new(service),
        Err(error) => {
            tracing::warn!(
                plugin_host = "start_failed",
                "plugin host unavailable; plugin tools will fail as unavailable: {error}"
            );
            return None;
        }
    };
    let supervisor = PluginHostSupervisor::new(
        Arc::clone(&service),
        host,
        BackoffPolicy::default(),
        DEFAULT_POLL_INTERVAL,
    )
    .start()
    .await;
    Some((service, supervisor))
}

/// 启动环境决定的初始渠道：仅在 `models.json` 不存在时落盘一次。
fn seed_channels(config: &Config) -> Vec<ModelChannel> {
    let updated_at = dsh_types::now_rfc3339();
    match config.model {
        ModelChoice::Fake => vec![ModelChannel {
            channel_code: "default".to_owned(),
            display_name: "Fake Model".to_owned(),
            provider_code: "fake".to_owned(),
            model_code: Some("fake".to_owned()),
            base_url: None,
            api_key_ref: None,
            protocol: "openai".to_owned(),
            enabled: true,
            updated_at,
        }],
        ModelChoice::DeepSeek => vec![ModelChannel {
            channel_code: "default".to_owned(),
            display_name: "DeepSeek".to_owned(),
            provider_code: "deepseek".to_owned(),
            model_code: Some("deepseek-chat".to_owned()),
            base_url: Some(config.model_base_url.clone()),
            api_key_ref: config
                .deepseek_api_key
                .clone()
                .filter(|key| !key.trim().is_empty()),
            protocol: "openai".to_owned(),
            enabled: true,
            updated_at,
        }],
    }
}
