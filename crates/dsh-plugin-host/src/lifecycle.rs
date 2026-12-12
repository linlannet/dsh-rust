//! 插件生命周期状态机与宿主服务。
//!
//! 维护 `installed → active → inactive/failed` 状态，把宿主工具注册进
//! [`ToolRegistry`]、把宿主推送的提示词汇入 [`PromptSet`]，并在宿主重启后对账。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsh_domain::{Tool, ToolRegistry};
use dsh_types::{Error, ErrorCode, JsonValue, PluginId, PluginState, PluginStatus};
use tokio::sync::{RwLock, Semaphore};
use tokio::task::JoinHandle;

use crate::client::PluginHostClient;
use crate::prompts::PromptSet;
use crate::security::{Permissions, load_manifest, verify_manifest};
use crate::tool::PluginTool;
use crate::transport::HostConfig;

/// 单宿主在途工具调用上限。
const DEFAULT_MAX_IN_FLIGHT: usize = 8;
/// `prompts/register` 通知方法名。
const PROMPTS_REGISTER_METHOD: &str = "prompts/register";

/// 插件运行时类型，对应契约 `pluginRuntimeType` 枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeType {
    /// JVM 原生宿主。
    JavaNative,
    /// Node 桥接宿主。
    NodeBridge,
}

impl RuntimeType {
    /// 从契约字符串解析；未知值返回 `None`。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "JAVA_NATIVE" => Some(Self::JavaNative),
            "NODE_BRIDGE" => Some(Self::NodeBridge),
            _ => None,
        }
    }

    /// 契约字符串。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::JavaNative => "JAVA_NATIVE",
            Self::NodeBridge => "NODE_BRIDGE",
        }
    }
}

/// 安装请求。
#[derive(Debug, Clone)]
pub struct InstallRequest {
    /// 插件标识。
    pub plugin_id: PluginId,
    /// 展示名（可选）。
    pub display_name: Option<String>,
    /// 插件版本。
    pub plugin_version: String,
    /// 运行时类型。
    pub runtime_type: RuntimeType,
    /// 插件来源路径，必须位于插件根目录之内。
    pub source_path: PathBuf,
    /// 入口类/模块（可选）。
    pub entrypoint: Option<String>,
}

/// 宿主隔离模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerMode {
    /// 单进程（0.2.2 行为）。
    None,
    /// 每个实例独立子进程（默认）。
    Process,
}

impl ContainerMode {
    /// 从配置字符串解析。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "process" => Some(Self::Process),
            _ => None,
        }
    }

    /// 配置字符串。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Process => "process",
        }
    }
}

/// 服务配置。
#[derive(Debug, Clone)]
pub struct PluginHostConfig {
    /// 插件根目录；`sourcePath` 必须位于其内。
    pub plugin_root: PathBuf,
    /// `tools/call` 超时。
    pub tool_timeout: Duration,
    /// 生命周期与 `tools/list`/`plugin.status` 调用超时。
    pub lifecycle_timeout: Duration,
    /// 单宿主在途调用上限。
    pub max_in_flight: usize,
    /// 宿主实例数（`DSH_PLUGIN_HOST_INSTANCES`，默认 1）。
    pub instances: usize,
    /// 隔离模式；`process` 每个实例独立子进程。
    pub container_mode: ContainerMode,
    /// 是否要求清单签名（无清单/无签名直接拒绝安装）。
    pub require_signature: bool,
    /// 清单验签共享密钥（`DSH_PLUGIN_VERIFY_KEYS`，逗号分隔）。
    pub verify_keys: Vec<String>,
    /// 是否强制权限声明；关闭时保持 0.2.2 的不限制行为。
    pub enforce_permissions: bool,
}

impl Default for PluginHostConfig {
    fn default() -> Self {
        Self {
            plugin_root: PathBuf::from("./plugins"),
            tool_timeout: Duration::from_secs(30),
            lifecycle_timeout: Duration::from_secs(10),
            max_in_flight: DEFAULT_MAX_IN_FLIGHT,
            instances: 1,
            container_mode: ContainerMode::Process,
            require_signature: false,
            verify_keys: Vec::new(),
            enforce_permissions: false,
        }
    }
}

/// 单个插件的本地状态快照。
#[derive(Clone)]
struct PluginMeta {
    state: PluginState,
    version: String,
    tools: Vec<String>,
    permissions: Permissions,
    /// 归属实例序号。
    instance: usize,
    /// 安装来源（reload 时重读清单）。
    source_path: PathBuf,
}

/// 插件宿主实例池中的单个实例。
struct HostInstance {
    /// 宿主客户端。
    client: Arc<RwLock<PluginHostClient>>,
    /// 实例级在途调用上限。
    semaphore: Arc<Semaphore>,
    /// 通知消费任务。
    notif_task: Mutex<Option<JoinHandle<()>>>,
}

/// 插件宿主服务：生命周期、工具注册、提示词汇集。
///
/// 支持多实例（P14）：插件按 ID 哈希路由到固定实例，实例间状态与在途调用隔离；
/// 工具注册表与提示词集合在服务级共享。
pub struct PluginHostService {
    instances: Vec<HostInstance>,
    registry: Arc<ToolRegistry>,
    prompts: Arc<PromptSet>,
    states: Mutex<HashMap<PluginId, PluginMeta>>,
    config: PluginHostConfig,
}

impl PluginHostService {
    /// 用已启动并完成握手的客户端构造单实例服务；会启动通知消费任务。
    pub fn from_client(
        client: PluginHostClient,
        registry: Arc<ToolRegistry>,
        prompts: Arc<PromptSet>,
        config: PluginHostConfig,
    ) -> Self {
        let semaphore = Arc::new(Semaphore::new(config.max_in_flight.max(1)));
        let instances = vec![HostInstance {
            client: Arc::new(RwLock::new(client)),
            semaphore,
            notif_task: Mutex::new(None),
        }];
        let service = Self {
            instances,
            registry,
            prompts,
            states: Mutex::new(HashMap::new()),
            config,
        };
        service.spawn_all_notification_consumers();
        service
    }

    /// 启动宿主、握手并构造服务。
    ///
    /// 实例数取 `config.instances`；每个实例是独立子进程（`process` 隔离）。
    pub async fn start(
        host: &HostConfig,
        registry: Arc<ToolRegistry>,
        prompts: Arc<PromptSet>,
        config: PluginHostConfig,
    ) -> Result<Self, Error> {
        let count = config.instances.max(1);
        let mut instances: Vec<HostInstance> = Vec::with_capacity(count);
        for _ in 0..count {
            let client = PluginHostClient::start(host).await?;
            if let Err(error) = client.initialize().await {
                // 已启动的实例需要回滚，避免孤儿进程。
                for instance in &instances {
                    let mut client = instance.client.write().await;
                    let _ = client.shutdown().await;
                }
                return Err(error);
            }
            instances.push(HostInstance {
                client: Arc::new(RwLock::new(client)),
                semaphore: Arc::new(Semaphore::new(config.max_in_flight.max(1))),
                notif_task: Mutex::new(None),
            });
        }
        let service = Self {
            instances,
            registry,
            prompts,
            states: Mutex::new(HashMap::new()),
            config,
        };
        service.spawn_all_notification_consumers();
        Ok(service)
    }

    /// 实例数量。
    pub fn instances(&self) -> usize {
        self.instances.len()
    }

    /// 提示词集合（注入模型请求用）。
    pub fn prompts(&self) -> Arc<PromptSet> {
        self.prompts.clone()
    }

    /// 工具注册表。
    pub fn registry(&self) -> Arc<ToolRegistry> {
        self.registry.clone()
    }

    /// 底层客户端句柄（实例 0），供 [`crate::hook::PluginHook`] 等桥接复用。
    pub fn client(&self) -> Arc<RwLock<PluginHostClient>> {
        self.instances[0].client.clone()
    }

    /// 宿主进程是否全部存活。
    pub async fn is_alive(&self) -> bool {
        for instance in &self.instances {
            if !instance.client.read().await.is_alive() {
                return false;
            }
        }
        true
    }

    /// 安装插件：校验请求与 `sourcePath` 白名单后调用宿主 `plugin.install`。
    pub async fn install(&self, request: InstallRequest) -> Result<PluginStatus, Error> {
        if request.plugin_version.trim().is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                "plugin version is required",
            ));
        }
        validate_source_path(&self.config.plugin_root, &request.source_path)?;

        // P13：清单加载、验签与权限提取；拒绝时记 failed 且不触达宿主。
        let permissions = self.resolve_permissions(
            &request.source_path,
            &request.plugin_id,
            &request.plugin_version,
        )?;
        let instance_index = self.instance_index(&request.plugin_id);

        // 重装前清理旧工具与提示词。
        self.unregister_tools(&request.plugin_id);
        self.prompts.remove_plugin(&request.plugin_id);

        let result = {
            let client = self.instances[instance_index].client.read().await;
            client
                .call(
                    "plugin.install",
                    install_params(&request),
                    self.config.lifecycle_timeout,
                )
                .await
        };
        match result {
            Ok(_) => {
                self.set_meta(
                    &request.plugin_id,
                    PluginMeta {
                        state: PluginState::Installed,
                        version: request.plugin_version.clone(),
                        tools: Vec::new(),
                        permissions: permissions.clone(),
                        instance: instance_index,
                        source_path: request.source_path.clone(),
                    },
                );
                Ok(self.status(&request.plugin_id).expect("installed plugin"))
            }
            Err(error) => {
                self.set_meta(
                    &request.plugin_id,
                    PluginMeta {
                        state: PluginState::Failed,
                        version: request.plugin_version.clone(),
                        tools: Vec::new(),
                        permissions: permissions.clone(),
                        instance: instance_index,
                        source_path: request.source_path.clone(),
                    },
                );
                Err(error)
            }
        }
    }

    /// 解析清单并按配置验签，返回该插件应生效的权限。
    fn resolve_permissions(
        &self,
        source: &Path,
        plugin_id: &PluginId,
        version: &str,
    ) -> Result<Permissions, Error> {
        let manifest = match load_manifest(source) {
            Ok(manifest) => manifest,
            Err(error) => {
                self.mark_failed_with_version(plugin_id, version);
                return Err(error);
            }
        };
        if self.config.require_signature && manifest.is_none() {
            self.mark_failed_with_version(plugin_id, version);
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                "plugin manifest required when signature verification is enabled",
            ));
        }
        if let Some(manifest) = &manifest {
            if manifest.signature.is_some() || self.config.require_signature {
                if let Err(error) = verify_manifest(manifest, &self.config.verify_keys) {
                    tracing::warn!(
                        target: "dsh_plugin_host",
                        audit = true,
                        plugin = %plugin_id,
                        "plugin signature rejected: {error}"
                    );
                    self.mark_failed_with_version(plugin_id, version);
                    return Err(error);
                }
            }
            if let Some(declared) = &manifest.plugin_id {
                if declared != plugin_id.as_str() {
                    self.mark_failed_with_version(plugin_id, version);
                    return Err(Error::new(
                        ErrorCode::InvalidRequest,
                        "plugin manifest pluginId does not match install request",
                    ));
                }
            }
            if let Some(declared) = &manifest.plugin_version {
                if declared != version {
                    self.mark_failed_with_version(plugin_id, version);
                    return Err(Error::new(
                        ErrorCode::InvalidRequest,
                        "plugin manifest pluginVersion does not match install request",
                    ));
                }
            }
        }
        Ok(if self.config.enforce_permissions {
            manifest
                .map(|manifest| manifest.permissions)
                .unwrap_or_default()
        } else {
            Permissions::unrestricted()
        })
    }

    /// 激活插件：幂等；失败态需先重新安装。
    pub async fn activate(&self, plugin_id: &PluginId) -> Result<PluginStatus, Error> {
        let current = self.get_meta(plugin_id).map(|meta| meta.state);
        match activate_action(current) {
            LifecycleAction::RejectNotFound => {
                Err(Error::new(ErrorCode::NotFound, "plugin not installed"))
            }
            LifecycleAction::RejectFailed => Err(Error::new(
                ErrorCode::InvalidRequest,
                "plugin is in failed state; reinstall required",
            )),
            LifecycleAction::Idempotent => Ok(self.status(plugin_id).expect("active plugin")),
            LifecycleAction::CallHost => {
                let instance = self.meta_instance(plugin_id);
                let result = {
                    let client = self.instances[instance].client.read().await;
                    client
                        .call(
                            "plugin.activate",
                            serde_json::json!({ "pluginId": plugin_id.to_string() }),
                            self.config.lifecycle_timeout,
                        )
                        .await
                };
                match result {
                    Ok(_) => {
                        if let Err(error) = self.refresh_tools(plugin_id, instance).await {
                            self.mark_failed(plugin_id);
                            return Err(error);
                        }
                        self.update_state(plugin_id, PluginState::Active);
                        Ok(self.status(plugin_id).expect("active plugin"))
                    }
                    Err(error) => {
                        self.mark_failed(plugin_id);
                        Err(error)
                    }
                }
            }
        }
    }

    /// 停用插件：幂等；失败态需先重新安装。
    pub async fn deactivate(&self, plugin_id: &PluginId) -> Result<PluginStatus, Error> {
        let current = self.get_meta(plugin_id).map(|meta| meta.state);
        match deactivate_action(current) {
            LifecycleAction::RejectNotFound => {
                Err(Error::new(ErrorCode::NotFound, "plugin not installed"))
            }
            LifecycleAction::RejectFailed => Err(Error::new(
                ErrorCode::InvalidRequest,
                "plugin is in failed state; reinstall required",
            )),
            LifecycleAction::Idempotent => {
                self.update_state(plugin_id, PluginState::Inactive);
                self.unregister_tools(plugin_id);
                self.prompts.remove_plugin(plugin_id);
                Ok(self.status(plugin_id).expect("inactive plugin"))
            }
            LifecycleAction::CallHost => {
                let instance = self.meta_instance(plugin_id);
                let result = {
                    let client = self.instances[instance].client.read().await;
                    client
                        .call(
                            "plugin.deactivate",
                            serde_json::json!({ "pluginId": plugin_id.to_string() }),
                            self.config.lifecycle_timeout,
                        )
                        .await
                };
                match result {
                    Ok(_) => {
                        self.update_state(plugin_id, PluginState::Inactive);
                        self.unregister_tools(plugin_id);
                        self.prompts.remove_plugin(plugin_id);
                        Ok(self.status(plugin_id).expect("inactive plugin"))
                    }
                    Err(error) => {
                        self.mark_failed(plugin_id);
                        Err(error)
                    }
                }
            }
        }
    }

    /// 列出全部插件状态（按插件 ID 排序）。
    pub fn list(&self) -> Vec<PluginStatus> {
        let states = self.states.lock().expect("states");
        let mut entries: Vec<PluginStatus> = states
            .iter()
            .map(|(id, meta)| PluginStatus {
                plugin_id: id.clone(),
                state: meta.state,
                version: meta.version.clone(),
                tools: meta.tools.len() as u32,
            })
            .collect();
        entries.sort_by_key(|a| a.plugin_id.to_string());
        entries
    }

    /// 查询单个插件状态。
    pub fn status(&self, plugin_id: &PluginId) -> Option<PluginStatus> {
        let states = self.states.lock().expect("states");
        states.get(plugin_id).map(|meta| PluginStatus {
            plugin_id: plugin_id.clone(),
            state: meta.state,
            version: meta.version.clone(),
            tools: meta.tools.len() as u32,
        })
    }

    /// 拉取某插件的工具列表并（重新）注册到 `ToolRegistry`。
    async fn refresh_tools(&self, plugin_id: &PluginId, instance: usize) -> Result<(), Error> {
        let result = {
            let client = self.instances[instance].client.read().await;
            client
                .call(
                    "tools/list",
                    serde_json::json!({ "pluginId": plugin_id.to_string() }),
                    self.config.lifecycle_timeout,
                )
                .await
        }?;
        let tools = result
            .get("tools")
            .and_then(|value| value.as_array())
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::InvalidResponse,
                    "tools/list result missing tools",
                )
            })?;
        self.unregister_tools(plugin_id);
        let permissions = self
            .get_meta(plugin_id)
            .map(|meta| meta.permissions)
            .unwrap_or_else(Permissions::unrestricted);
        let mut registered = Vec::new();
        for raw in tools {
            if let Some(raw_name) = raw.get("name").and_then(|value| value.as_str()) {
                if !permissions.allows_tool(raw_name) {
                    tracing::warn!(
                        target: "dsh_plugin_host",
                        audit = true,
                        plugin = %plugin_id,
                        tool = %raw_name,
                        "plugin tool denied by manifest permissions"
                    );
                    continue;
                }
            }
            let Some(tool) = PluginTool::from_host_tool(
                self.instances[instance].client.clone(),
                plugin_id.clone(),
                raw,
                self.config.tool_timeout,
                self.instances[instance].semaphore.clone(),
                permissions.clone(),
            ) else {
                continue;
            };
            let name = tool.descriptor().name.clone();
            if self.registry.get(&name).is_some() {
                tracing::warn!(
                    target: "dsh_plugin_host",
                    plugin = %plugin_id,
                    tool = %name,
                    "skipping plugin tool: name conflict in registry"
                );
                continue;
            }
            self.registry.register(Arc::new(tool) as Arc<dyn Tool>);
            registered.push(name);
        }
        self.set_tools(plugin_id, registered);
        Ok(())
    }

    /// 对账：以各宿主 `plugin.status` 为准恢复本地状态与工具注册。
    ///
    /// 插件归属固定：已归属其它实例的插件不会被当前实例「抢走」，
    /// 从而在实例崩溃重启后仍保持路由稳定。
    pub async fn reconcile(&self) -> Result<Vec<PluginStatus>, Error> {
        for (index, instance) in self.instances.iter().enumerate() {
            let result = {
                let client = instance.client.read().await;
                client
                    .call(
                        "plugin.status",
                        serde_json::json!({}),
                        self.config.lifecycle_timeout,
                    )
                    .await
            };
            let result = match result {
                Ok(result) => result,
                Err(error) => {
                    tracing::warn!(
                        target: "dsh_plugin_host",
                        instance = index,
                        "reconcile skipped instance: {error}"
                    );
                    continue;
                }
            };
            let plugins = result
                .get("plugins")
                .and_then(|value| value.as_array())
                .ok_or_else(|| {
                    Error::new(
                        ErrorCode::InvalidResponse,
                        "plugin.status result missing plugins",
                    )
                })?;
            for entry in plugins {
                let Some(id_str) = entry.get("pluginId").and_then(|value| value.as_str()) else {
                    continue;
                };
                let Ok(plugin_id) = PluginId::parse(id_str) else {
                    tracing::warn!(
                        target: "dsh_plugin_host",
                        id = %id_str,
                        "host reported invalid plugin id"
                    );
                    continue;
                };
                if let Some(existing) = self.get_meta(&plugin_id) {
                    if existing.instance != index {
                        continue;
                    }
                }
                let state = entry
                    .get("state")
                    .and_then(|value| value.as_str())
                    .and_then(PluginState::parse)
                    .unwrap_or(PluginState::Installed);
                let version = entry
                    .get("version")
                    .and_then(|value| value.as_str())
                    .unwrap_or_default()
                    .to_string();
                self.upsert_meta(&plugin_id, state, version, index);
                if state == PluginState::Active {
                    if let Err(error) = self.refresh_tools(&plugin_id, index).await {
                        tracing::warn!(
                            target: "dsh_plugin_host",
                            plugin = %plugin_id,
                            "reconcile refresh_tools failed: {error}"
                        );
                    }
                } else {
                    self.unregister_tools(&plugin_id);
                }
            }
        }
        Ok(self.list())
    }

    /// 重新连接宿主（用于重启）：仅重建已退出的实例，其它实例不受影响。
    pub async fn reconnect_with(&self, host: &HostConfig) -> Result<(), Error> {
        let mut reconnected = false;
        for instance in &self.instances {
            if instance.client.read().await.is_alive() {
                continue;
            }
            let client = PluginHostClient::start(host).await?;
            client.initialize().await?;
            {
                let mut guard = instance.client.write().await;
                *guard = client;
            }
            reconnected = true;
            self.spawn_notification_consumer(instance);
        }
        if reconnected {
            tracing::info!(target: "dsh_plugin_host", "plugin host instances reconnected");
        }
        self.reconcile().await?;
        Ok(())
    }

    /// 关闭：停止通知消费并关闭全部宿主进程。
    pub async fn shutdown(&self) -> Result<(), Error> {
        let mut first_error = None;
        for instance in &self.instances {
            if let Some(handle) = instance.notif_task.lock().expect("notif task").take() {
                handle.abort();
            }
            let mut client = instance.client.write().await;
            if let Err(error) = client.shutdown().await {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// 优雅关闭：先停用全部 `active` 插件，再通知各宿主退出；
    /// 超过 `grace` 未完成则强制结束进程。
    pub async fn shutdown_gracefully(&self, grace: Duration) -> Result<(), Error> {
        let active: Vec<PluginId> = self
            .list()
            .into_iter()
            .filter(|status| status.state == PluginState::Active)
            .map(|status| status.plugin_id)
            .collect();
        for plugin_id in active {
            if let Err(error) = self.deactivate(&plugin_id).await {
                tracing::warn!(
                    target: "dsh_plugin_host",
                    plugin = %plugin_id,
                    "deactivate on shutdown failed: {error}"
                );
            }
        }
        let mut first_error = None;
        for instance in &self.instances {
            if let Some(handle) = instance.notif_task.lock().expect("notif task").take() {
                handle.abort();
            }
            let mut client = instance.client.write().await;
            match tokio::time::timeout(grace, client.shutdown()).await {
                Ok(result) => {
                    if let Err(error) = result {
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
                Err(_) => {
                    tracing::warn!(
                        target: "dsh_plugin_host",
                        grace_ms = grace.as_millis(),
                        "plugin host shutdown timed out; forcing kill"
                    );
                    if let Err(error) = client.force_kill().await {
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn spawn_all_notification_consumers(&self) {
        for instance in &self.instances {
            self.spawn_notification_consumer(instance);
        }
    }

    fn spawn_notification_consumer(&self, instance: &HostInstance) {
        if let Some(handle) = instance.notif_task.lock().expect("notif task").take() {
            handle.abort();
        }
        let client = instance.client.clone();
        let prompts = self.prompts.clone();
        let handle = tokio::spawn(async move {
            let rx = {
                let guard = client.read().await;
                guard.notifications()
            };
            let Some(mut rx) = rx else {
                return;
            };
            while let Some((method, params)) = rx.recv().await {
                match method.as_str() {
                    PROMPTS_REGISTER_METHOD => {
                        if let Some((plugin_id, name, order, text)) = parse_prompt_register(&params)
                        {
                            prompts.register(plugin_id, name, order, text);
                        } else {
                            tracing::warn!(
                                target: "dsh_plugin_host",
                                "invalid prompts/register notification"
                            );
                        }
                    }
                    other => {
                        tracing::debug!(
                            target: "dsh_plugin_host",
                            method = %other,
                            "host notification"
                        );
                    }
                }
            }
        });
        *instance.notif_task.lock().expect("notif task") = Some(handle);
    }

    /// 热重载单个插件：停用 → 重读清单/验签 → 激活。
    ///
    /// 不重启宿主、不影响其它插件；在途调用持有已构造的工具句柄继续执行，
    /// 新调用在工具重新注册前返回不可用。
    pub async fn reload(&self, plugin_id: &PluginId) -> Result<PluginStatus, Error> {
        let meta = self
            .get_meta(plugin_id)
            .ok_or_else(|| Error::new(ErrorCode::NotFound, "plugin not installed"))?;
        if meta.source_path.as_os_str().is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidRequest,
                "plugin source path is unknown; reinstall required before reload",
            ));
        }
        let permissions = self.resolve_permissions(&meta.source_path, plugin_id, &meta.version)?;
        self.deactivate(plugin_id).await?;
        self.set_permissions(plugin_id, permissions);
        self.activate(plugin_id).await
    }

    /// 插件路由到的实例序号（按插件 ID 哈希）。
    pub fn instance_of(&self, plugin_id: &PluginId) -> usize {
        self.instance_index(plugin_id)
    }

    fn instance_index(&self, plugin_id: &PluginId) -> usize {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        plugin_id.as_str().hash(&mut hasher);
        (hasher.finish() as usize) % self.instances.len()
    }

    /// 插件归属实例；未登记时按哈希路由。
    fn meta_instance(&self, plugin_id: &PluginId) -> usize {
        self.get_meta(plugin_id)
            .map(|meta| meta.instance)
            .unwrap_or_else(|| self.instance_index(plugin_id))
    }

    fn get_meta(&self, plugin_id: &PluginId) -> Option<PluginMeta> {
        self.states.lock().expect("states").get(plugin_id).cloned()
    }

    fn set_permissions(&self, plugin_id: &PluginId, permissions: Permissions) {
        let mut states = self.states.lock().expect("states");
        if let Some(meta) = states.get_mut(plugin_id) {
            meta.permissions = permissions;
        }
    }

    fn set_meta(&self, plugin_id: &PluginId, meta: PluginMeta) {
        self.states
            .lock()
            .expect("states")
            .insert(plugin_id.clone(), meta);
    }

    fn set_tools(&self, plugin_id: &PluginId, tools: Vec<String>) {
        let instance = self.meta_instance(plugin_id);
        let source_path = self
            .get_meta(plugin_id)
            .map(|meta| meta.source_path)
            .unwrap_or_default();
        let mut states = self.states.lock().expect("states");
        let meta = states
            .entry(plugin_id.clone())
            .or_insert_with(|| PluginMeta {
                state: PluginState::Installed,
                version: String::new(),
                tools: Vec::new(),
                permissions: Permissions::unrestricted(),
                instance,
                source_path,
            });
        meta.tools = tools;
    }

    fn update_state(&self, plugin_id: &PluginId, state: PluginState) {
        let mut states = self.states.lock().expect("states");
        if let Some(meta) = states.get_mut(plugin_id) {
            meta.state = state;
        }
    }

    fn upsert_meta(
        &self,
        plugin_id: &PluginId,
        state: PluginState,
        version: String,
        instance: usize,
    ) {
        let mut states = self.states.lock().expect("states");
        let meta = states
            .entry(plugin_id.clone())
            .or_insert_with(|| PluginMeta {
                state,
                version: version.clone(),
                tools: Vec::new(),
                permissions: if self.config.enforce_permissions {
                    Permissions::default()
                } else {
                    Permissions::unrestricted()
                },
                instance,
                source_path: PathBuf::new(),
            });
        meta.state = state;
        meta.version = version;
    }

    fn mark_failed(&self, plugin_id: &PluginId) {
        self.update_state(plugin_id, PluginState::Failed);
    }

    /// 安装前拒绝时记录版本与失败态（尚无权限声明，取最小权限）。
    fn mark_failed_with_version(&self, plugin_id: &PluginId, version: &str) {
        let instance = self.meta_instance(plugin_id);
        let source_path = self
            .get_meta(plugin_id)
            .map(|meta| meta.source_path)
            .unwrap_or_default();
        self.set_meta(
            plugin_id,
            PluginMeta {
                state: PluginState::Failed,
                version: version.to_owned(),
                tools: Vec::new(),
                permissions: Permissions::default(),
                instance,
                source_path,
            },
        );
    }

    fn unregister_tools(&self, plugin_id: &PluginId) {
        let names = self
            .get_meta(plugin_id)
            .map(|meta| meta.tools)
            .unwrap_or_default();
        for name in &names {
            self.registry.unregister(name);
        }
        self.set_tools(plugin_id, Vec::new());
    }
}

/// 状态机动作（纯函数，便于单测）。
#[derive(Debug, PartialEq, Eq)]
enum LifecycleAction {
    /// 调用宿主。
    CallHost,
    /// 已在目标态，幂等返回，不调用宿主。
    Idempotent,
    /// 拒绝：插件不存在。
    RejectNotFound,
    /// 拒绝：插件处于失败态。
    RejectFailed,
}

fn activate_action(current: Option<PluginState>) -> LifecycleAction {
    match current {
        None => LifecycleAction::RejectNotFound,
        Some(PluginState::Failed) => LifecycleAction::RejectFailed,
        Some(PluginState::Active) => LifecycleAction::Idempotent,
        Some(PluginState::Installed) | Some(PluginState::Inactive) => LifecycleAction::CallHost,
    }
}

fn deactivate_action(current: Option<PluginState>) -> LifecycleAction {
    match current {
        None => LifecycleAction::RejectNotFound,
        Some(PluginState::Failed) => LifecycleAction::RejectFailed,
        Some(PluginState::Inactive) | Some(PluginState::Installed) => LifecycleAction::Idempotent,
        Some(PluginState::Active) => LifecycleAction::CallHost,
    }
}

/// 校验 `source` 必须位于 `root` 之内。
///
/// 判定顺序：先确认根目录存在，再尝试规范化源路径。
/// 源路径存在时按真实路径（解引用符号链接）判定；不存在时退回词法判定，
/// 以便把「越出白名单」与「路径不存在」区分开，避免越界请求被误报为缺失文件。
fn validate_source_path(root: &Path, source: &Path) -> Result<(), Error> {
    let canonical_root = root.canonicalize().map_err(|_| {
        Error::new(
            ErrorCode::InvalidRequest,
            "plugin root directory does not exist",
        )
    })?;
    match source.canonicalize() {
        Ok(canonical_source) => {
            if canonical_source.starts_with(&canonical_root) {
                Ok(())
            } else {
                Err(outside_root_error())
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if absolute_path(source)?.starts_with(&absolute_path(root)?) {
                Err(Error::new(
                    ErrorCode::InvalidRequest,
                    "plugin source path does not exist",
                ))
            } else {
                Err(outside_root_error())
            }
        }
        Err(_) => Err(Error::new(
            ErrorCode::InvalidRequest,
            "plugin source path cannot be resolved",
        )),
    }
}

fn outside_root_error() -> Error {
    Error::new(
        ErrorCode::InvalidRequest,
        "plugin source path is outside plugin root",
    )
}

/// 转成绝对路径并做词法规范化（不触碰文件系统，允许路径不存在）。
fn absolute_path(path: &Path) -> Result<PathBuf, Error> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| {
                Error::new(
                    ErrorCode::InvalidRequest,
                    "plugin source path cannot be resolved",
                )
            })?
            .join(path)
    };
    Ok(normalize_lexically(&absolute))
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn install_params(request: &InstallRequest) -> JsonValue {
    let mut map = serde_json::Map::new();
    map.insert(
        "pluginId".into(),
        serde_json::json!(request.plugin_id.to_string()),
    );
    map.insert(
        "sourcePath".into(),
        serde_json::json!(request.source_path.to_string_lossy()),
    );
    map.insert(
        "runtimeType".into(),
        serde_json::json!(request.runtime_type.as_str()),
    );
    if let Some(name) = &request.display_name {
        map.insert("displayName".into(), serde_json::json!(name));
    }
    map.insert(
        "pluginVersion".into(),
        serde_json::json!(request.plugin_version),
    );
    if let Some(entrypoint) = &request.entrypoint {
        map.insert("entrypoint".into(), serde_json::json!(entrypoint));
    }
    JsonValue::Object(map)
}

fn parse_prompt_register(params: &JsonValue) -> Option<(Option<PluginId>, String, i64, String)> {
    let name = params.get("name").and_then(|value| value.as_str())?;
    let order = params.get("order").and_then(|value| value.as_i64())?;
    let text = params.get("text").and_then(|value| value.as_str())?;
    let plugin_id = params
        .get("pluginId")
        .and_then(|value| value.as_str())
        .and_then(|value| PluginId::parse(value).ok());
    Some((plugin_id, name.to_string(), order, text.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn runtime_type_parses_contract_values() {
        assert_eq!(
            RuntimeType::parse("JAVA_NATIVE"),
            Some(RuntimeType::JavaNative)
        );
        assert_eq!(
            RuntimeType::parse("NODE_BRIDGE"),
            Some(RuntimeType::NodeBridge)
        );
        assert_eq!(RuntimeType::parse("PYTHON"), None);
        assert_eq!(RuntimeType::JavaNative.as_str(), "JAVA_NATIVE");
    }

    #[test]
    fn activate_rejects_unknown_and_failed() {
        assert_eq!(activate_action(None), LifecycleAction::RejectNotFound);
        assert_eq!(
            activate_action(Some(PluginState::Failed)),
            LifecycleAction::RejectFailed
        );
        assert_eq!(
            activate_action(Some(PluginState::Active)),
            LifecycleAction::Idempotent
        );
        assert_eq!(
            activate_action(Some(PluginState::Installed)),
            LifecycleAction::CallHost
        );
        assert_eq!(
            activate_action(Some(PluginState::Inactive)),
            LifecycleAction::CallHost
        );
    }

    #[test]
    fn deactivate_is_idempotent_for_inactive_and_installed() {
        assert_eq!(deactivate_action(None), LifecycleAction::RejectNotFound);
        assert_eq!(
            deactivate_action(Some(PluginState::Failed)),
            LifecycleAction::RejectFailed
        );
        assert_eq!(
            deactivate_action(Some(PluginState::Active)),
            LifecycleAction::CallHost
        );
        assert_eq!(
            deactivate_action(Some(PluginState::Inactive)),
            LifecycleAction::Idempotent
        );
        assert_eq!(
            deactivate_action(Some(PluginState::Installed)),
            LifecycleAction::Idempotent
        );
    }

    #[test]
    fn source_path_must_live_inside_plugin_root() {
        let base = std::env::temp_dir().join(format!("dsh-p4-src-{}", std::process::id()));
        let root = base.join("plugins");
        let inside = root.join("allowed.jar");
        let outside = base.join("secret.jar");
        fs::create_dir_all(&root).expect("create root");
        fs::write(&inside, b"x").expect("write inside");
        fs::write(&outside, b"x").expect("write outside");

        assert!(validate_source_path(&root, &inside).is_ok());
        let error = validate_source_path(&root, &outside).expect_err("outside rejected");
        assert_eq!(error.code(), ErrorCode::InvalidRequest);
        assert_eq!(error.message(), "plugin source path is outside plugin root");

        let missing = root.join("missing.jar");
        let error = validate_source_path(&root, &missing).expect_err("missing rejected");
        assert_eq!(error.code(), ErrorCode::InvalidRequest);
        assert_eq!(error.message(), "plugin source path does not exist");

        // 越界且不存在：仍应报越界，避免把越权探测误报成缺失文件。
        let missing_outside = base.join("missing-secret.jar");
        let error = validate_source_path(&root, &missing_outside).expect_err("outside rejected");
        assert_eq!(error.message(), "plugin source path is outside plugin root");

        // 相对路径按当前目录解析后同样受白名单约束。
        let error = validate_source_path(&root, Path::new("../secret.jar"))
            .expect_err("relative traversal rejected");
        assert_eq!(error.message(), "plugin source path is outside plugin root");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parses_prompt_register_with_optional_plugin_id() {
        let params = serde_json::json!({
            "pluginId": "p1",
            "name": "intro",
            "order": 5,
            "text": "hello",
        });
        let (plugin_id, name, order, text) = parse_prompt_register(&params).expect("parse");
        assert_eq!(plugin_id, Some(PluginId::parse("p1").unwrap()));
        assert_eq!(name, "intro");
        assert_eq!(order, 5);
        assert_eq!(text, "hello");

        let no_plugin = serde_json::json!({ "name": "a", "order": 0, "text": "b" });
        let (plugin_id, ..) = parse_prompt_register(&no_plugin).expect("parse");
        assert!(plugin_id.is_none());

        let missing = serde_json::json!({ "name": "a", "text": "b" });
        assert!(parse_prompt_register(&missing).is_none());
    }
}
