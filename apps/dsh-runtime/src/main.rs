//! dsh-runtime：HTTP + ReAct 最小闭环入口。

mod config;

use std::sync::Arc;
use std::time::Duration;

use config::{Config, ModelChoice, StoreKind};
use dsh_case::{AgentService, RunRegistry, RunnerConfig, ToolRegistry};
use dsh_domain::{EventLog, ModelPort, SessionRepository, Tool};
use dsh_http::AppState;
use dsh_infra::{
    ClockTool, FakeModel, FakeScript, InMemorySessionEventLog, InMemorySessionRepository,
    ReadFileSandbox, ReadFileTool, SqliteEventLog, SqliteSessionRepository, SqliteStore,
};
use dsh_plugin_host::{
    BackoffPolicy, DEFAULT_HOOK_TIMEOUT, DEFAULT_POLL_INTERVAL, HostConfig, PluginHook,
    PluginHostConfig, PluginHostService, PluginHostSupervisor, PromptSet,
};
use dsh_types::CONTRACT_VERSION;

/// 关闭时等待宿主退出的宽限期。
const PLUGIN_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env().map_err(|error| format!("invalid configuration: {error}"))?;

    let model: Arc<dyn ModelPort> = match config.model {
        ModelChoice::Fake => Arc::new(FakeModel::new(FakeScript::parse(&config.fake_script))),
        ModelChoice::DeepSeek => build_deepseek(&config)?,
    };

    let sandbox = Arc::new(ReadFileSandbox::new(
        config.workspace_root.clone(),
        config.read_file_max_bytes,
    )?);
    let registry = ToolRegistry::default();
    registry.register(Arc::new(dsh_infra::EchoTool) as Arc<dyn Tool>);
    registry.register(Arc::new(ClockTool) as Arc<dyn Tool>);
    registry.register(Arc::new(ReadFileTool::new(sandbox)) as Arc<dyn Tool>);
    let tools = Arc::new(registry);

    let (sessions, events): (Arc<dyn SessionRepository>, Arc<dyn EventLog>) =
        match config.store_kind {
            StoreKind::Sqlite => {
                // 打开即建目录并执行迁移，失败直接以非零码退出
                let store = Arc::new(SqliteStore::open(&config.db_path).map_err(|error| {
                    format!(
                        "failed to open database {}: {error}",
                        config.db_path.display()
                    )
                })?);
                (
                    Arc::new(SqliteSessionRepository::new(Arc::clone(&store))),
                    Arc::new(SqliteEventLog::new(store)),
                )
            }
            StoreKind::Memory => (
                Arc::new(InMemorySessionRepository::default()),
                Arc::new(InMemorySessionEventLog::default()),
            ),
        };

    // 插件宿主（可选）：启动失败只告警，服务继续以内置工具运行。
    let plugins = start_plugin_host(&config, Arc::clone(&tools)).await;

    let runs = Arc::new(RunRegistry::default());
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
    );
    if let Some((host, _)) = &plugins {
        agent = agent
            .with_prompt_source(host.prompts())
            .with_tool_hook(Arc::new(PluginHook::new(
                host.client(),
                None,
                DEFAULT_HOOK_TIMEOUT,
            )));
    }
    let service = Arc::new(agent);

    let mut state =
        AppState::new(Arc::clone(&service)).with_stream_budget(config.stream_budget_bytes);
    if let Some((host, _)) = &plugins {
        state = state.with_plugins(Arc::clone(host), config.plugin_admin_token.clone());
    }
    let plugin_count = plugins
        .as_ref()
        .map(|(host, _)| host.list().len())
        .unwrap_or(0);

    tracing::info!(
        bind = %config.bind_addr,
        model = config.model_name(),
        store = config.store_name(),
        db = %config.db_label(),
        tools = tools.len(),
        stream_budget_bytes = config.stream_budget_bytes,
        plugin_host = config.plugin_host_label(),
        plugin_root = %config.plugin_root.display(),
        plugins = plugin_count,
        contract = CONTRACT_VERSION,
        version = env!("CARGO_PKG_VERSION"),
        "dsh-runtime starting"
    );

    let shutdown_service = Arc::clone(&service);
    let shutdown_host = plugins.as_ref().map(|(host, _)| Arc::clone(host));
    let shutdown_supervisor = plugins
        .as_ref()
        .map(|(_, supervisor)| Arc::clone(supervisor));
    let shutdown = async move {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("shutdown signal received");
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
    dsh_http::serve(&config.bind_addr, state, shutdown)
        .await
        .map_err(|error| format!("failed to serve: {error}").into())
}

/// 启动插件宿主与监督器；未配置命令返回 `None`，启动失败告警后同样返回 `None`。
async fn start_plugin_host(
    config: &Config,
    registry: Arc<ToolRegistry>,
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
        ..Default::default()
    };
    let service =
        match PluginHostService::start(&host, registry, Arc::new(PromptSet::new()), plugin_config)
            .await
        {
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

#[cfg(feature = "deepseek")]
fn build_deepseek(config: &Config) -> Result<Arc<dyn ModelPort>, Box<dyn std::error::Error>> {
    let api_key = config
        .deepseek_api_key
        .clone()
        .filter(|key| !key.trim().is_empty())
        .ok_or("DEEPSEEK_API_KEY is required when DSH_MODEL=deepseek")?;
    let model =
        dsh_infra::DeepSeekModel::new(api_key, config.model_base_url.clone(), "deepseek-chat")?;
    Ok(Arc::new(model))
}

#[cfg(not(feature = "deepseek"))]
fn build_deepseek(_config: &Config) -> Result<Arc<dyn ModelPort>, Box<dyn std::error::Error>> {
    Err("DSH_MODEL=deepseek requires building with --features deepseek".into())
}
