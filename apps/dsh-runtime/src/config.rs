//! 环境变量配置。

use std::path::PathBuf;
use std::time::Duration;

use dsh_types::{TimeoutAction, ToolPolicy};

/// 模型选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelChoice {
    /// 假模型。
    Fake,
    /// DeepSeek。
    DeepSeek,
}

/// 运行时配置。
#[derive(Debug, Clone)]
pub struct Config {
    /// 监听地址。
    pub bind_addr: String,
    /// 模型选择。
    pub model: ModelChoice,
    /// Fake 脚本名。
    pub fake_script: String,
    /// 最大步数。
    pub max_steps: usize,
    /// 工具超时。
    pub tool_timeout: Duration,
    /// 模型超时。
    pub model_timeout: Duration,
    /// 工作区根。
    pub workspace_root: PathBuf,
    /// 单文件读取上限。
    pub read_file_max_bytes: usize,
    /// 存储后端名（`DSH_STORE`，由注册表解析）。
    pub store: String,
    /// 数据库文件路径。
    pub db_path: PathBuf,
    /// 单 run SSE 字节预算。
    pub stream_budget_bytes: usize,
    /// DeepSeek 密钥。
    pub deepseek_api_key: Option<String>,
    /// DeepSeek 基址。
    pub model_base_url: String,
    /// 模型渠道配置文件（默认与数据库同目录的 `models.json`）。
    pub models_file: PathBuf,
    /// 宿主可执行文件；`None` 表示不启用插件宿主。
    pub plugin_host_cmd: Option<String>,
    /// 宿主参数，按数组传递，不经 shell。
    pub plugin_host_args: Vec<String>,
    /// 插件根目录（安装路径白名单）。
    pub plugin_root: PathBuf,
    /// 插件工具调用超时。
    pub plugin_tool_timeout: Duration,
    /// 宿主握手超时。
    pub plugin_host_start_timeout: Duration,
    /// 插件管理端点 token；`None` 时仅允许回环访问。
    pub plugin_admin_token: Option<String>,
    /// 是否要求插件清单签名。
    pub plugin_require_signature: bool,
    /// 插件清单验签共享密钥。
    pub plugin_verify_keys: Vec<String>,
    /// 是否强制插件权限声明。
    pub plugin_enforce_permissions: bool,
    /// 插件宿主实例数（`DSH_PLUGIN_HOST_INSTANCES`）。
    pub plugin_host_instances: usize,
    /// 插件宿主隔离模式（`DSH_PLUGIN_CONTAINER_MODE`：`none`/`process`）。
    pub plugin_container_mode: dsh_plugin_host::ContainerMode,
    /// 本机 API 密钥；`Some` 时启用 `X-API-Key`/`Bearer` 鉴权（桌面 sidecar 注入）。
    pub api_key: Option<String>,
    /// 多 API Key（逗号分隔 `key[:tenant]`）；与 `api_key` 合并启用多租户鉴权。
    pub api_keys: Option<String>,
    /// API Key 受限文件（每行 `key[:tenant]`）；运行期增删会回写该文件。
    pub api_keys_file: Option<PathBuf>,
    /// 缺省租户（`DSH_DEFAULT_TENANT`），无租户上报时归属该租户。
    pub default_tenant: dsh_types::TenantId,
    /// CORS 允许的 Origin 白名单；为空表示回显任意 Origin（本机桌面场景）。
    pub cors_origins: Vec<String>,
    /// 兼容面严格模式：未实现端点返回 404 而非降级响应。
    pub compat_strict: bool,
    /// 工具策略；`None` 表示未配置（默认放行）。
    pub tool_policy: Option<ToolPolicy>,
    /// 审批等待超时。
    pub approval_timeout: Duration,
    /// 审批超时动作。
    pub approval_on_timeout: TimeoutAction,
    /// 事件保留天数；`0` 表示不清理。
    pub event_retention_days: u64,
    /// 清理前是否先归档（默认 `true`）。
    pub event_archive_before_clean: bool,
    /// 事件归档目录（默认 `<db 所在目录>/archive`）。
    pub event_archive_dir: PathBuf,
    /// 连接器账号配置（凭据、OAuth 端点与令牌缓存密钥）。
    pub connectors: dsh_infra::ConnectorSettings,
}

/// 命令行覆盖项，优先级高于同名环境变量。
///
/// 由 sidecar 的 `--bind`/`--api-key`/`--data-dir` 解析而来，避免在多线程前
/// 调用 `std::env::set_var`（edition 2024 下为 unsafe）。
#[derive(Debug, Default, Clone)]
pub struct EnvOverrides {
    /// 覆盖 `DSH_BIND_ADDR`。
    pub bind_addr: Option<String>,
    /// 覆盖 `DSH_API_KEY`。
    pub api_key: Option<String>,
    /// 覆盖 `DSH_DB_PATH`。
    pub db_path: Option<PathBuf>,
    /// 覆盖 `DSH_PLUGIN_ROOT`。
    pub plugin_root: Option<PathBuf>,
}

impl Config {
    /// 从环境变量读取配置（无覆盖项，等价 `from_env_with(EnvOverrides::default())`）。
    ///
    /// 主入口使用 `from_env_with`；本函数保留作为无覆盖项的便捷入口与测试锚点。
    #[allow(dead_code)]
    pub fn from_env() -> Result<Self, String> {
        Self::from_env_with(EnvOverrides::default())
    }

    /// 从环境变量读取配置，`overrides` 中为 `Some` 的字段优先于环境变量。
    pub fn from_env_with(overrides: EnvOverrides) -> Result<Self, String> {
        let model = match env_or("DSH_MODEL", "fake").as_str() {
            "fake" => ModelChoice::Fake,
            "deepseek" => ModelChoice::DeepSeek,
            other => {
                return Err(format!(
                    "unsupported DSH_MODEL: {other} (expected fake or deepseek)"
                ));
            }
        };
        let max_steps = parse_usize("DSH_MAX_STEPS", 8)?;
        if max_steps == 0 {
            return Err("DSH_MAX_STEPS must be greater than zero".to_owned());
        }
        let read_file_max_bytes = parse_usize("DSH_READ_FILE_MAX_BYTES", 262_144)?;
        if read_file_max_bytes == 0 {
            return Err("DSH_READ_FILE_MAX_BYTES must be greater than zero".to_owned());
        }
        let store = env_or("DSH_STORE", "sqlite");
        if !dsh_infra::builtin_storage_names().contains(&store.as_str()) {
            return Err(format!(
                "unsupported DSH_STORE: {store} (available: {})",
                dsh_infra::builtin_storage_names().join(", ")
            ));
        }
        let db_path = overrides
            .db_path
            .clone()
            .unwrap_or_else(|| PathBuf::from(env_or("DSH_DB_PATH", "./data/dsh-rust.db")));
        if db_path.as_os_str().is_empty() {
            return Err("DSH_DB_PATH must not be empty".to_owned());
        }
        let models_file = optional_env("DSH_MODELS_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                db_path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join("models.json")
            });
        let stream_budget_bytes = parse_usize(
            "DSH_STREAM_BUDGET_BYTES",
            dsh_http::sse::DEFAULT_STREAM_BUDGET_BYTES,
        )?;
        if stream_budget_bytes == 0 {
            return Err("DSH_STREAM_BUDGET_BYTES must be greater than zero".to_owned());
        }
        let plugin_tool_timeout_ms = parse_u64("DSH_PLUGIN_TOOL_TIMEOUT_MS", 30_000)?;
        if plugin_tool_timeout_ms == 0 {
            return Err("DSH_PLUGIN_TOOL_TIMEOUT_MS must be greater than zero".to_owned());
        }
        let plugin_host_start_timeout_ms = parse_u64("DSH_PLUGIN_HOST_START_TIMEOUT_MS", 10_000)?;
        if plugin_host_start_timeout_ms == 0 {
            return Err("DSH_PLUGIN_HOST_START_TIMEOUT_MS must be greater than zero".to_owned());
        }
        let plugin_root = overrides
            .plugin_root
            .clone()
            .unwrap_or_else(|| PathBuf::from(env_or("DSH_PLUGIN_ROOT", "./plugins")));
        if plugin_root.as_os_str().is_empty() {
            return Err("DSH_PLUGIN_ROOT must not be empty".to_owned());
        }
        let bind_addr = overrides
            .bind_addr
            .clone()
            .unwrap_or_else(|| env_or("DSH_BIND_ADDR", "127.0.0.1:8090"));
        let api_key = overrides
            .api_key
            .clone()
            .or_else(|| optional_env("DSH_API_KEY"));
        let api_keys = optional_env("DSH_API_KEYS");
        let api_keys_file = optional_env("DSH_API_KEYS_FILE").map(PathBuf::from);
        let default_tenant = match optional_env("DSH_DEFAULT_TENANT") {
            None => dsh_types::TenantId::parse("default").expect("default tenant id is valid"),
            Some(value) => dsh_types::TenantId::parse(value).map_err(|error| {
                format!("DSH_DEFAULT_TENANT must be a valid tenant id: {error}")
            })?,
        };
        let cors_origins: Vec<String> = env_or("DSH_CORS_ORIGINS", "")
            .split(',')
            .map(str::trim)
            .filter(|origin| !origin.is_empty())
            .map(str::to_string)
            .collect();
        let compat_strict = parse_bool("DSH_COMPAT_STRICT");
        let tool_policy = load_tool_policy()?;
        let approval_timeout_s = parse_u64("DSH_APPROVAL_TIMEOUT_S", 300)?;
        if approval_timeout_s == 0 {
            return Err("DSH_APPROVAL_TIMEOUT_S must be greater than zero".to_owned());
        }
        let approval_on_timeout = match optional_env("DSH_APPROVAL_ON_TIMEOUT") {
            None => TimeoutAction::Deny,
            Some(value) => TimeoutAction::parse(&value).ok_or_else(|| {
                format!("unsupported DSH_APPROVAL_ON_TIMEOUT: {value} (expected allow or deny)")
            })?,
        };
        let event_retention_days = parse_u64("DSH_EVENT_RETENTION_DAYS", 0)?;
        let event_archive_before_clean = match optional_env("DSH_EVENT_ARCHIVE_BEFORE_CLEAN") {
            None => true,
            Some(value) => match value.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                other => {
                    return Err(format!(
                        "DSH_EVENT_ARCHIVE_BEFORE_CLEAN must be a boolean: {other}"
                    ));
                }
            },
        };
        let event_archive_dir = optional_env("DSH_EVENT_ARCHIVE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                db_path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join("archive")
            });
        let plugin_require_signature = parse_bool("DSH_PLUGIN_REQUIRE_SIGNATURE");
        let plugin_verify_keys: Vec<String> = env_or("DSH_PLUGIN_VERIFY_KEYS", "")
            .split(',')
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_owned)
            .collect();
        if plugin_require_signature && plugin_verify_keys.is_empty() {
            return Err(
                "DSH_PLUGIN_REQUIRE_SIGNATURE=1 requires DSH_PLUGIN_VERIFY_KEYS".to_owned(),
            );
        }
        let plugin_enforce_permissions = parse_bool("DSH_PLUGIN_ENFORCE_PERMISSIONS");
        let plugin_host_instances = parse_u64("DSH_PLUGIN_HOST_INSTANCES", 1)? as usize;
        if plugin_host_instances == 0 {
            return Err("DSH_PLUGIN_HOST_INSTANCES must be at least 1".to_owned());
        }
        let plugin_container_mode = match optional_env("DSH_PLUGIN_CONTAINER_MODE") {
            None => dsh_plugin_host::ContainerMode::Process,
            Some(value) => dsh_plugin_host::ContainerMode::parse(&value).ok_or_else(|| {
                format!(
                    "DSH_PLUGIN_CONTAINER_MODE must be none or process (docker is not implemented): {value}"
                )
            })?,
        };
        Ok(Self {
            bind_addr,
            model,
            fake_script: env_or("DSH_FAKE_SCRIPT", "echo"),
            max_steps,
            tool_timeout: Duration::from_millis(parse_u64("DSH_TOOL_TIMEOUT_MS", 5_000)?),
            model_timeout: Duration::from_millis(parse_u64("DSH_MODEL_TIMEOUT_MS", 60_000)?),
            workspace_root: std::env::var("DSH_WORKSPACE_ROOT")
                .map(PathBuf::from)
                .unwrap_or_else(|_| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))),
            read_file_max_bytes,
            store,
            db_path,
            stream_budget_bytes,
            deepseek_api_key: std::env::var("DEEPSEEK_API_KEY").ok(),
            model_base_url: env_or("DSH_MODEL_BASE_URL", "https://api.deepseek.com"),
            models_file,
            plugin_host_cmd: optional_env("DSH_PLUGIN_HOST_CMD"),
            plugin_host_args: env_or("DSH_PLUGIN_HOST_ARGS", "")
                .split_whitespace()
                .map(str::to_string)
                .collect(),
            plugin_root,
            plugin_tool_timeout: Duration::from_millis(plugin_tool_timeout_ms),
            plugin_host_start_timeout: Duration::from_millis(plugin_host_start_timeout_ms),
            plugin_admin_token: optional_env("DSH_PLUGIN_ADMIN_TOKEN"),
            plugin_require_signature,
            plugin_verify_keys,
            plugin_enforce_permissions,
            plugin_host_instances,
            plugin_container_mode,
            api_key,
            api_keys,
            api_keys_file,
            default_tenant,
            cors_origins,
            compat_strict,
            tool_policy,
            approval_timeout: Duration::from_secs(approval_timeout_s),
            approval_on_timeout,
            event_retention_days,
            event_archive_before_clean,
            event_archive_dir,
            connectors: connector_settings(),
        })
    }

    /// 是否启用插件宿主。
    pub fn plugin_host_enabled(&self) -> bool {
        self.plugin_host_cmd.is_some()
    }

    /// 启动日志中的宿主标识。
    pub fn plugin_host_label(&self) -> &'static str {
        if self.plugin_host_enabled() {
            "enabled"
        } else {
            "disabled"
        }
    }

    /// 模型名称，用于启动日志。
    pub fn model_name(&self) -> &'static str {
        match self.model {
            ModelChoice::Fake => "fake",
            ModelChoice::DeepSeek => "deepseek",
        }
    }

    /// 存储名称，用于启动日志。
    pub fn store_name(&self) -> &str {
        &self.store
    }

    /// 启动日志中的数据库标识；内存模式不落盘。
    pub fn db_label(&self) -> String {
        if self.store == "sqlite" {
            self.db_path.display().to_string()
        } else {
            "<memory>".to_owned()
        }
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_owned())
}

/// 连接器配置：凭据缺失表示未接入，端点均可用环境变量覆盖。
fn connector_settings() -> dsh_infra::ConnectorSettings {
    use dsh_infra::connector::{dingtalk, feishu, linear, notion, wecom};
    dsh_infra::ConnectorSettings {
        token_key: optional_env("DSH_CONNECTOR_TOKEN_KEY"),
        feishu: dsh_infra::FeishuSettings {
            app_id: optional_env("DSH_FEISHU_APP_ID"),
            app_secret: optional_env("DSH_FEISHU_APP_SECRET"),
            token_endpoint: env_or("DSH_FEISHU_TOKEN_ENDPOINT", feishu::DEFAULT_TOKEN_ENDPOINT),
        },
        wecom: dsh_infra::WeComSettings {
            corp_id: optional_env("DSH_WECOM_CORP_ID"),
            corp_secret: optional_env("DSH_WECOM_CORP_SECRET"),
            token_endpoint: env_or("DSH_WECOM_TOKEN_ENDPOINT", wecom::DEFAULT_TOKEN_ENDPOINT),
        },
        dingtalk: dsh_infra::DingTalkSettings {
            app_key: optional_env("DSH_DINGTALK_APP_KEY"),
            app_secret: optional_env("DSH_DINGTALK_APP_SECRET"),
            token_endpoint: env_or(
                "DSH_DINGTALK_TOKEN_ENDPOINT",
                dingtalk::DEFAULT_TOKEN_ENDPOINT,
            ),
        },
        notion: dsh_infra::NotionSettings {
            client_id: optional_env("DSH_NOTION_CLIENT_ID"),
            client_secret: optional_env("DSH_NOTION_CLIENT_SECRET"),
            redirect_uri: env_or("DSH_NOTION_REDIRECT_URI", notion::DEFAULT_REDIRECT_URI),
            authorize_endpoint: env_or(
                "DSH_NOTION_AUTHORIZE_ENDPOINT",
                notion::DEFAULT_AUTHORIZE_ENDPOINT,
            ),
            token_endpoint: env_or("DSH_NOTION_TOKEN_ENDPOINT", notion::DEFAULT_TOKEN_ENDPOINT),
            revoke_endpoint: env_or(
                "DSH_NOTION_REVOKE_ENDPOINT",
                notion::DEFAULT_REVOKE_ENDPOINT,
            ),
        },
        linear: dsh_infra::LinearSettings {
            client_id: optional_env("DSH_LINEAR_CLIENT_ID"),
            client_secret: optional_env("DSH_LINEAR_CLIENT_SECRET"),
            redirect_uri: env_or("DSH_LINEAR_REDIRECT_URI", linear::DEFAULT_REDIRECT_URI),
            authorize_endpoint: env_or(
                "DSH_LINEAR_AUTHORIZE_ENDPOINT",
                linear::DEFAULT_AUTHORIZE_ENDPOINT,
            ),
            token_endpoint: env_or("DSH_LINEAR_TOKEN_ENDPOINT", linear::DEFAULT_TOKEN_ENDPOINT),
            scope: env_or("DSH_LINEAR_SCOPE", linear::DEFAULT_SCOPE),
        },
    }
}

/// 读取并解析 `DSH_TOOL_POLICY` 指向的策略 JSON；未配置返回 `None`。
fn load_tool_policy() -> Result<Option<ToolPolicy>, String> {
    let Some(path) = optional_env("DSH_TOOL_POLICY") else {
        return Ok(None);
    };
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("DSH_TOOL_POLICY 读取失败（{path}）：{error}"))?;
    let policy = serde_json::from_str::<ToolPolicy>(&text)
        .map_err(|error| format!("DSH_TOOL_POLICY 解析失败（{path}）：{error}"))?;
    Ok(Some(policy))
}

/// 读取可选变量；缺失或仅空白视为未配置。
fn optional_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// 解析布尔开关；`1`/`true`/`yes`/`on`（大小写不敏感）为真，其余（含未配置）为假。
fn parse_bool(key: &str) -> bool {
    matches!(
        env_or(key, "").to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn parse_usize(key: &str, default: usize) -> Result<usize, String> {
    match std::env::var(key) {
        Ok(value) => value
            .parse::<usize>()
            .map_err(|_| format!("{key} must be a positive integer")),
        Err(_) => Ok(default),
    }
}

fn parse_u64(key: &str, default: u64) -> Result<u64, String> {
    match std::env::var(key) {
        Ok(value) => value
            .parse::<u64>()
            .map_err(|_| format!("{key} must be a positive integer")),
        Err(_) => Ok(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_win_over_env_for_bind_and_key() {
        let overrides = EnvOverrides {
            bind_addr: Some("127.0.0.1:9999".to_owned()),
            api_key: Some("sidecar-secret".to_owned()),
            db_path: Some(PathBuf::from("/tmp/dsh-override.db")),
            plugin_root: Some(PathBuf::from("/tmp/dsh-override-plugins")),
        };
        let cfg = Config::from_env_with(overrides).expect("config should build");
        assert_eq!(cfg.bind_addr, "127.0.0.1:9999");
        assert_eq!(cfg.api_key.as_deref(), Some("sidecar-secret"));
        assert_eq!(cfg.db_path, PathBuf::from("/tmp/dsh-override.db"));
        assert_eq!(cfg.plugin_root, PathBuf::from("/tmp/dsh-override-plugins"));
    }

    #[test]
    fn empty_overrides_falls_back_to_env() {
        // 不依赖具体环境值，仅保证无覆盖项时不报错。
        let cfg = Config::from_env().expect("from_env should build");
        let _ = cfg.bind_addr;
    }
}
