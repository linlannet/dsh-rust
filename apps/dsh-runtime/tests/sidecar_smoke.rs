//! Managed sidecar 端到端冒烟（Unix only）：
//! 模拟 dsh-desktop 的 Managed 拉起逻辑——spawn → 读 stdout 首行 ready →
//! 用 ready 上报的端口访问健康检查 → 发 SIGTERM → 断言退出码 0。
//!
//! 对应 `spec.md` A10/A11：鉴权 401/200、白名单与 SIGTERM 优雅退出。

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// 被测二进制路径（cargo 在集成测试编译期注入）。
fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_dsh-runtime"))
}

/// drop 时兜底杀掉子进程，避免测试失败留下孤儿进程。
struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 带超时读取子进程 stdout 首行；超时或 EOF 返回 `None`。
fn first_line_with_timeout(stdout: std::process::ChildStdout, timeout: Duration) -> Option<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        let _ = tx.send(line);
    });
    rx.recv_timeout(timeout).ok()
}

/// 发一个极简 HTTP/1.0 GET，返回原始响应文本。
fn http_get(port: u16, path: &str, api_key: Option<&str>) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to sidecar");
    let mut req = format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1\r\n");
    if let Some(key) = api_key {
        req.push_str(&format!("X-API-Key: {key}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).expect("write request");
    let mut buf = String::new();
    stream.read_to_string(&mut buf).expect("read response");
    buf
}

#[test]
fn sidecar_handshake_and_graceful_shutdown() {
    let tmp = std::env::temp_dir().join(format!("dsh-sidecar-smoke-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("create temp data dir");

    let mut child = Command::new(bin())
        .args([
            "--bind",
            "127.0.0.1:0",
            "--api-key",
            "smoke-key",
            "--data-dir",
            tmp.to_str().expect("temp path is valid utf-8"),
        ])
        .env("DSH_MODEL", "fake")
        .env("DSH_STORE", "sqlite")
        .env("RUST_LOG", "warn")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn dsh-runtime");
    let pid = child.id();
    let stdout = child.stdout.take().expect("stdout must be piped");
    let mut guard = Guard(child);

    // 1) stdout 首行即 ready JSON，且端口为实际监听端口。
    let ready = first_line_with_timeout(stdout, Duration::from_secs(5))
        .expect("timed out waiting for ready line on stdout");
    assert!(
        ready.trim_start().starts_with('{'),
        "first stdout line must be JSON ready, got: {ready}"
    );
    let v: serde_json::Value = serde_json::from_str(&ready).expect("ready line is valid JSON");
    assert_eq!(v["event"], "ready");
    let port = v["port"].as_u64().expect("ready carries port") as u16;
    assert!(port > 0, "port must be non-zero (got OS-assigned port)");
    assert_eq!(
        v["pid"].as_u64(),
        Some(pid as u64),
        "ready pid must match child"
    );
    assert!(v["version"].is_string(), "ready carries version");
    assert!(v["contract"].is_string(), "ready carries contract version");

    // 2) ready 上报的端口真实可连接，/health 免鉴权返回 200。
    let resp = http_get(port, "/health", Some("smoke-key"));
    assert!(
        resp.contains("200"),
        "health should return 200, got: {resp}"
    );

    // 2.1) A10：受保护端点缺 key → 401 + A0401；带 key → 200。
    let resp = http_get(port, "/api/harness/console/sessions", None);
    assert!(
        resp.contains("401") && resp.contains("A0401"),
        "protected endpoint without key should return 401/A0401, got: {resp}"
    );
    let resp = http_get(port, "/api/harness/console/sessions", Some("smoke-key"));
    assert!(
        resp.contains("200"),
        "protected endpoint with key should return 200, got: {resp}"
    );
    // 2.2) 白名单：config/effective 免鉴权（桌面 readHealth 轮询）。
    let resp = http_get(port, "/api/harness/config/effective", None);
    assert!(
        resp.contains("200"),
        "config/effective should be exempt from auth, got: {resp}"
    );

    // 3) 发 SIGTERM，≤12s 内优雅退出且退出码为 0。
    let kill_status = Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()
        .expect("run kill -TERM");
    assert!(kill_status.success(), "kill -TERM failed");

    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    let exit_code = loop {
        if let Ok(Some(status)) = guard.0.try_wait() {
            break status.code();
        }
        if std::time::Instant::now() >= deadline {
            panic!("sidecar did not exit within 12s after SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(
        exit_code,
        Some(0),
        "sidecar must exit 0 on SIGTERM (got {exit_code:?})"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
