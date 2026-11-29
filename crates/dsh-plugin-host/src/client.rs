//! 插件宿主客户端：请求关联、超时、握手与关闭。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsh_types::{Error, ErrorCode, JsonValue};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::rpc::{self, Incoming, PROTOCOL_VERSION};
use crate::transport::{HostConfig, HostProcess, ReadLine, WriteLine};

/// 宿主主动推送的通知：方法名 + 参数。
pub type HostNotification = (String, JsonValue);

/// 通知通道容量；超出则丢弃（通知为尽力而为）。
const NOTIFICATION_CHANNEL_CAPACITY: usize = 64;

/// 握手结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitializeInfo {
    /// 协商后的协议版本。
    pub protocol_version: String,
    /// 宿主声明的能力。
    pub capabilities: Vec<String>,
    /// 宿主版本。
    pub host_version: Option<String>,
}

impl InitializeInfo {
    /// 宿主是否声明了某能力。
    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|item| item == capability)
    }
}

/// 插件宿主客户端。
pub struct PluginHostClient {
    writer: AsyncMutex<Box<dyn WriteLine>>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Incoming>>>>,
    alive: Arc<AtomicBool>,
    process: AsyncMutex<HostProcess>,
    next_id: AtomicU64,
    start_timeout: Duration,
    reader: Option<JoinHandle<()>>,
    notif_rx: Mutex<Option<mpsc::Receiver<HostNotification>>>,
}

impl PluginHostClient {
    /// 启动宿主进程并建立读写通道；握手需显式调用 [`Self::initialize`]。
    pub async fn start(config: &HostConfig) -> Result<Self, Error> {
        let (process, reader, writer) = HostProcess::spawn(config)?;
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Incoming>>>> = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let (notif_tx, notif_rx) = mpsc::channel(NOTIFICATION_CHANNEL_CAPACITY);
        let reader_task = spawn_reader(
            Box::new(reader),
            Arc::clone(&pending),
            Arc::clone(&alive),
            notif_tx.clone(),
        );
        Ok(Self {
            writer: AsyncMutex::new(Box::new(writer)),
            pending,
            alive,
            process: AsyncMutex::new(process),
            next_id: AtomicU64::new(1),
            start_timeout: config.start_timeout,
            reader: Some(reader_task),
            notif_rx: Mutex::new(Some(notif_rx)),
        })
    }

    /// 执行握手：校验协议版本并发送 `notifications/initialized`。
    pub async fn initialize(&self) -> Result<InitializeInfo, Error> {
        let params = serde_json::json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientInfo": {
                "name": "dsh-rust",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        let result = self.call("initialize", params, self.start_timeout).await?;
        let protocol_version = result
            .get("protocolVersion")
            .and_then(JsonValue::as_str)
            .unwrap_or_default()
            .to_string();
        if protocol_version != PROTOCOL_VERSION {
            return Err(Error::new(
                ErrorCode::InvalidResponse,
                format!("unsupported plugin host protocol: {protocol_version}"),
            ));
        }
        let capabilities = result
            .get("capabilities")
            .and_then(JsonValue::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let host_version = result
            .get("hostVersion")
            .and_then(JsonValue::as_str)
            .map(str::to_string);
        self.notify("notifications/initialized", serde_json::json!({}))
            .await?;
        Ok(InitializeInfo {
            protocol_version,
            capabilities,
            host_version,
        })
    }

    /// 发送请求并等待响应。
    pub async fn call(
        &self,
        method: &str,
        params: JsonValue,
        timeout: Duration,
    ) -> Result<JsonValue, Error> {
        self.ensure_alive()?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let frame = rpc::encode_request(id, method, params)?;
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(id, sender);

        {
            let mut writer = self.writer.lock().await;
            if let Err(error) = writer.write_line(&frame).await {
                self.pending
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .remove(&id);
                return Err(error);
            }
        }

        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(Incoming::Response { result, .. })) => Ok(result),
            Ok(Ok(Incoming::Failure { error, .. })) => Err(rpc::rpc_error_to_error(&error)),
            Ok(Ok(_)) => Err(Error::new(
                ErrorCode::InvalidResponse,
                "unexpected plugin host frame for request",
            )),
            Ok(Err(_)) => Err(Error::new(
                ErrorCode::Unavailable,
                format!("plugin host closed while calling {method}"),
            )),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .remove(&id);
                Err(Error::new(
                    ErrorCode::Timeout,
                    format!("plugin host call timed out: {method}"),
                ))
            }
        }
    }

    /// 发送通知（无响应）。
    pub async fn notify(&self, method: &str, params: JsonValue) -> Result<(), Error> {
        let frame = rpc::encode_notification(method, params)?;
        self.writer.lock().await.write_line(&frame).await
    }

    /// 发送 `shutdown` 并终止子进程。
    pub async fn shutdown(&mut self) -> Result<(), Error> {
        let _ = self
            .call("shutdown", serde_json::json!({}), Duration::from_secs(2))
            .await;
        self.force_kill().await
    }

    /// 立即终止：标记不可用、停止读任务并强制结束子进程。
    pub async fn force_kill(&mut self) -> Result<(), Error> {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(reader) = self.reader.take() {
            reader.abort();
        }
        let mut process = self.process.lock().await;
        let _ = process.kill().await;
        Ok(())
    }

    /// 宿主进程是否仍在运行。
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// 取走宿主通知接收端；仅第一次调用返回 `Some`，供上层消费
    /// `prompts/register` 等宿主主动推送的通知。未取走时通知将被丢弃。
    pub fn notifications(&self) -> Option<mpsc::Receiver<HostNotification>> {
        self.notif_rx
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
    }

    fn ensure_alive(&self) -> Result<(), Error> {
        if self.is_alive() {
            Ok(())
        } else {
            Err(Error::new(
                ErrorCode::Unavailable,
                "plugin host is not running",
            ))
        }
    }
}

fn spawn_reader(
    mut reader: Box<dyn ReadLine>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Incoming>>>>,
    alive: Arc<AtomicBool>,
    notif_tx: mpsc::Sender<HostNotification>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let line = match reader.read_line().await {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(target: "dsh_plugin_host", "host read failed: {error}");
                    break;
                }
            };
            if line.trim().is_empty() {
                continue;
            }
            match rpc::decode(&line) {
                Ok(Incoming::Notification { method, params, .. }) => {
                    if notif_tx.try_send((method.clone(), params)).is_err() {
                        tracing::debug!(
                            target: "dsh_plugin_host",
                            method = %method,
                            "host notification dropped (no receiver or channel full)"
                        );
                    }
                }
                Ok(frame) => {
                    let Some(id) = frame.id() else {
                        continue;
                    };
                    let sender = pending
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .remove(&id);
                    match sender {
                        Some(sender) => {
                            let _ = sender.send(frame);
                        }
                        None => tracing::warn!(
                            target: "dsh_plugin_host",
                            "dropped response for unknown request id {id}"
                        ),
                    }
                }
                Err(error) => {
                    tracing::warn!(target: "dsh_plugin_host", "invalid host frame: {error}");
                }
            }
        }
        alive.store(false, Ordering::SeqCst);
        pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        tracing::info!(target: "dsh_plugin_host", "plugin host connection closed");
    })
}
