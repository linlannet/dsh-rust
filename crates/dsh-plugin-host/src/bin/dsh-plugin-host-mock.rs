//! 最小插件宿主，仅用于集成测试。
//!
//! 支持命令行参数与环境变量：
//! - `--exit-on-call` 或 `DSH_MOCK_EXIT_ON_CALL=1`：收到 `tools/call` 后直接退出（模拟崩溃）；
//! - `--ignore-call` 或 `DSH_MOCK_IGNORE_CALL=1`：收到 `tools/call` 后不回包（模拟超时）；
//! - `--ignore-hook` 或 `DSH_MOCK_IGNORE_HOOK=1`：收到 `hooks/invoke` 后不回包（模拟 Hook 超时）；
//! - `--state-file <path>`：把插件状态持久化到该文件，重启后恢复（用于对账测试）。

use std::process::ExitCode;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MockPlugin {
    plugin_id: String,
    version: String,
    state: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct MockState {
    plugins: Vec<MockPlugin>,
}

impl MockState {
    fn load(path: &Option<String>) -> Self {
        let Some(path) = path else {
            return Self::default();
        };
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    fn save(&self, path: &Option<String>) {
        let Some(path) = path else {
            return;
        };
        if let Ok(text) = serde_json::to_string(self) {
            let _ = std::fs::write(path, text);
        }
    }

    fn upsert(&mut self, plugin_id: &str, version: &str, state: &str) {
        if let Some(plugin) = self
            .plugins
            .iter_mut()
            .find(|plugin| plugin.plugin_id == plugin_id)
        {
            plugin.version = version.to_string();
            plugin.state = state.to_string();
        } else {
            self.plugins.push(MockPlugin {
                plugin_id: plugin_id.to_string(),
                version: version.to_string(),
                state: state.to_string(),
            });
        }
    }

    fn set_state(&mut self, plugin_id: &str, state: &str) {
        if let Some(plugin) = self
            .plugins
            .iter_mut()
            .find(|plugin| plugin.plugin_id == plugin_id)
        {
            plugin.state = state.to_string();
        }
    }

    fn is_known(&self, plugin_id: &str) -> bool {
        self.plugins
            .iter()
            .any(|plugin| plugin.plugin_id == plugin_id)
    }
}

fn now_tool() -> Value {
    json!({
        "name": "now",
        "description": "返回固定时间",
        "inputSchema": {"type": "object", "properties": {}},
    })
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exit_on_call = args.iter().any(|arg| arg == "--exit-on-call")
        || std::env::var("DSH_MOCK_EXIT_ON_CALL").is_ok();
    let ignore_call = args.iter().any(|arg| arg == "--ignore-call")
        || std::env::var("DSH_MOCK_IGNORE_CALL").is_ok();
    let ignore_hook = args.iter().any(|arg| arg == "--ignore-hook")
        || std::env::var("DSH_MOCK_IGNORE_HOOK").is_ok();
    let state_file = args
        .iter()
        .position(|arg| arg == "--state-file")
        .and_then(|index| args.get(index + 1).cloned());

    let mut state = MockState::load(&state_file);

    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(method) = frame["method"].as_str() else {
            continue;
        };
        let id = frame["id"].as_u64();

        if method == "notifications/initialized" {
            continue;
        }
        if method == "tools/call" && exit_on_call {
            return ExitCode::FAILURE;
        }
        if method == "tools/call" && ignore_call {
            continue;
        }
        if method == "hooks/invoke" && ignore_hook {
            continue;
        }

        let Some(id) = id else {
            continue;
        };

        let mut notification: Option<Value> = None;
        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "dsh-plugin-host/1",
                    "capabilities": ["tools", "hooks", "prompts", "lifecycle"],
                    "hostVersion": env!("CARGO_PKG_VERSION"),
                    "args": args,
                },
            }),
            "tools/list" => {
                let tools = match frame["params"]["pluginId"].as_str() {
                    Some(plugin_id) if state.is_known(plugin_id) => vec![now_tool()],
                    Some(_) => Vec::new(),
                    None => vec![now_tool()],
                };
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "tools": tools },
                })
            }
            "tools/call" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{"type": "text", "text": "2026-11-27T00:00:00Z"}],
                    "isError": false,
                },
            }),
            "hooks/invoke" => {
                let deny = frame["params"]["arguments"]["deny"]
                    .as_bool()
                    .unwrap_or(false);
                if deny {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {"decision": "deny", "reason": "requested by test"},
                    })
                } else {
                    json!({"jsonrpc": "2.0", "id": id, "result": {"decision": "allow"}})
                }
            }
            "plugin.install" => {
                let plugin_id = frame["params"]["pluginId"].as_str().unwrap_or("");
                let version = frame["params"]["pluginVersion"].as_str().unwrap_or("0.0.0");
                state.upsert(plugin_id, version, "installed");
                state.save(&state_file);
                json!({"jsonrpc": "2.0", "id": id, "result": {}})
            }
            "plugin.activate" => {
                let plugin_id = frame["params"]["pluginId"].as_str().unwrap_or("");
                state.set_state(plugin_id, "active");
                state.save(&state_file);
                notification = Some(json!({
                    "jsonrpc": "2.0",
                    "method": "prompts/register",
                    "params": {
                        "pluginId": plugin_id,
                        "name": "demo-prompt",
                        "order": 0,
                        "text": "You are a helpful assistant with plugin powers.",
                    },
                }));
                json!({"jsonrpc": "2.0", "id": id, "result": {}})
            }
            "plugin.deactivate" => {
                let plugin_id = frame["params"]["pluginId"].as_str().unwrap_or("");
                state.set_state(plugin_id, "inactive");
                state.save(&state_file);
                json!({"jsonrpc": "2.0", "id": id, "result": {}})
            }
            "plugin.status" => {
                let plugins: Vec<Value> = state
                    .plugins
                    .iter()
                    .map(|plugin| {
                        json!({
                            "pluginId": plugin.plugin_id,
                            "state": plugin.state,
                            "version": plugin.version,
                            "tools": 1,
                        })
                    })
                    .collect();
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "plugins": plugins },
                })
            }
            "prompts/register" | "shutdown" => {
                json!({"jsonrpc": "2.0", "id": id, "result": {}})
            }
            other => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("method not found: {other}")},
            }),
        };

        let mut text = response.to_string();
        text.push('\n');
        if let Some(notify) = notification {
            text.push_str(&notify.to_string());
            text.push('\n');
        }
        if stdout.write_all(text.as_bytes()).await.is_err() {
            return ExitCode::FAILURE;
        }
        if stdout.flush().await.is_err() {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
