//! 宿主进程与标准 IO 传输。
//!
//! 抽象为读写两个 trait，后续可替换为 socket/TLS 实现。

use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use dsh_domain::BoxFuture;
use dsh_types::{Error, ErrorCode};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// 宿主进程启动配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConfig {
    /// 可执行文件路径。
    pub program: String,
    /// 参数数组，按原样传递，不经 shell。
    pub args: Vec<String>,
    /// 握手超时。
    pub start_timeout: Duration,
}

impl HostConfig {
    /// 以程序路径构造，默认启动超时 10s。
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            start_timeout: Duration::from_secs(10),
        }
    }

    /// 追加参数。
    pub fn with_args(mut self, args: impl IntoIterator<Item = String>) -> Self {
        self.args = args.into_iter().collect();
        self
    }
}

/// 逐行写端。
pub trait WriteLine: Send {
    /// 写入一行（自动补换行并刷新）。
    fn write_line<'a>(&'a mut self, line: &'a str) -> BoxFuture<'a, Result<(), Error>>;
}

/// 逐行读端。
pub trait ReadLine: Send {
    /// 读取一行；EOF 返回 `None`。
    fn read_line(&mut self) -> BoxFuture<'_, Result<Option<String>, Error>>;
}

/// 标准输入写端。
pub struct StdioWriter {
    inner: ChildStdin,
}

impl WriteLine for StdioWriter {
    fn write_line<'a>(&'a mut self, line: &'a str) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            self.inner
                .write_all(line.as_bytes())
                .await
                .map_err(io_error)?;
            self.inner.write_all(b"\n").await.map_err(io_error)?;
            self.inner.flush().await.map_err(io_error)
        })
    }
}

/// 标准输出读端。
pub struct StdioReader {
    inner: BufReader<ChildStdout>,
}

impl ReadLine for StdioReader {
    fn read_line(&mut self) -> BoxFuture<'_, Result<Option<String>, Error>> {
        Box::pin(async move {
            let mut line = String::new();
            let read = self.inner.read_line(&mut line).await.map_err(io_error)?;
            if read == 0 {
                return Ok(None);
            }
            if line.ends_with('\n') {
                line.pop();
                if line.ends_with('\r') {
                    line.pop();
                }
            }
            Ok(Some(line))
        })
    }
}

/// 宿主子进程句柄。
pub struct HostProcess {
    child: Child,
}

impl HostProcess {
    /// 启动宿主并拆分标准输入输出；stderr 由后台任务转日志。
    pub fn spawn(config: &HostConfig) -> Result<(Self, StdioReader, StdioWriter), Error> {
        let mut command = Command::new(&config.program);
        command
            .args(&config.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| {
            Error::new(
                ErrorCode::Unavailable,
                format!("failed to start plugin host {:?}: {error}", config.program),
            )
        })?;
        let stdin = child.stdin.take().ok_or_else(|| missing_pipe("stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| missing_pipe("stdout"))?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::warn!(target: "dsh_plugin_host", "host stderr: {line}");
                }
            });
        }
        Ok((
            Self { child },
            StdioReader {
                inner: BufReader::new(stdout),
            },
            StdioWriter { inner: stdin },
        ))
    }

    /// 终止宿主进程。
    pub async fn kill(&mut self) -> Result<(), Error> {
        self.child.kill().await.map_err(io_error)
    }

    /// 非阻塞检查是否已退出。
    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, Error> {
        self.child.try_wait().map_err(io_error)
    }

    /// 等待宿主退出。
    pub async fn wait(&mut self) -> Result<ExitStatus, Error> {
        self.child.wait().await.map_err(io_error)
    }
}

fn io_error(error: io::Error) -> Error {
    Error::new(
        ErrorCode::Unavailable,
        format!("plugin host io error: {error}"),
    )
}

fn missing_pipe(name: &str) -> Error {
    Error::new(
        ErrorCode::Internal,
        format!("plugin host {name} pipe is unavailable"),
    )
}
