//! 桌面 SSE profile：把 `RunEvent` 翻译为桌面白名单事件。
//!
//! 与原生 `sse::encode` 并列，由 `/api/agent/stream` 按请求体形态选择：
//! - `message`（字符串）→ 本模块（`meta/chunk/step_break/tool_result/done/error`）
//! - `content`（数组）→ 原生 `sse::encode`（契约不变）

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::response::sse::{Event, KeepAlive, Sse};
use dsh_domain::RunEvent;
use dsh_types::ErrorCode;
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;

/// 构造桌面 SSE 响应并显式指定字节预算。
pub fn desktop_response_with_budget(
    rx: UnboundedReceiver<RunEvent>,
    budget: usize,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    Sse::new(DesktopEventStream::new(rx, budget)).keep_alive(
        KeepAlive::new()
            .interval(std::time::Duration::from_secs(15))
            .text("keepalive"),
    )
}

/// 桌面事件流：维护 `seq`、预算与运行上下文。
struct DesktopEventStream {
    rx: UnboundedReceiver<RunEvent>,
    seq: u64,
    budget: usize,
    emitted_bytes: usize,
    finished: bool,
    session_id: String,
    run_id: String,
    /// 工具完成时需要先 `step_break` 再 `tool_result`，第二帧暂存到这里。
    pending: Option<(String, String)>,
}

impl DesktopEventStream {
    fn new(rx: UnboundedReceiver<RunEvent>, budget: usize) -> Self {
        Self {
            rx,
            seq: 0,
            budget,
            emitted_bytes: 0,
            finished: false,
            session_id: String::new(),
            run_id: String::new(),
            pending: None,
        }
    }

    /// 编码一帧并按预算计数；超预算时改为唯一终态 `error` 并结束流。
    fn frame(&mut self, name: &str, data: String) -> Event {
        if self.finished {
            return Event::default();
        }
        let size = name.len() + data.len();
        if self.emitted_bytes + size > self.budget {
            self.finished = true;
            self.seq += 1;
            return Event::default()
                .event("error")
                .id(self.seq.to_string())
                .data(budget_exceeded_data(self.budget));
        }
        self.emitted_bytes += size;
        self.seq += 1;
        Event::default()
            .event(name)
            .id(self.seq.to_string())
            .data(data)
    }
}

impl futures_util::Stream for DesktopEventStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.finished {
            return Poll::Ready(None);
        }
        if let Some((name, data)) = self.pending.take() {
            let event = self.frame(&name, data);
            if self.finished {
                return Poll::Ready(Some(Ok(event)));
            }
            return Poll::Ready(Some(Ok(event)));
        }
        loop {
            match self.rx.poll_recv(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Ready(Some(event)) => {
                    if let Some((name, data)) = translate(&mut self, event) {
                        let frame = self.frame(&name, data);
                        return Poll::Ready(Some(Ok(frame)));
                    }
                }
            }
        }
    }
}

/// 翻译单条运行事件；返回 `None` 表示该事件不产生桌面帧（当前没有）。
fn translate(stream: &mut DesktopEventStream, event: RunEvent) -> Option<(String, String)> {
    match event {
        RunEvent::Started {
            agent_id,
            session_id,
            run_id,
        } => {
            stream.session_id = session_id.as_str().to_owned();
            stream.run_id = run_id.as_str().to_owned();
            Some((
                "meta".to_owned(),
                json!({
                    "sessionId": session_id.as_str(),
                    "runId": run_id.as_str(),
                    "agentId": agent_id.as_str(),
                })
                .to_string(),
            ))
        }
        RunEvent::Chunk { message_id, delta } => Some((
            "chunk".to_owned(),
            json!({"content": delta, "delta": delta, "messageId": message_id}).to_string(),
        )),
        RunEvent::ToolCall {
            tool_call_id,
            name,
            status,
            arguments,
            result,
            error,
        } => {
            let running = status == dsh_domain::ToolCallStatus::Started;
            let status_text = if running {
                "running"
            } else if status == dsh_domain::ToolCallStatus::Completed {
                "success"
            } else {
                "error"
            };
            let mut break_payload = json!({
                "toolName": name,
                "callId": tool_call_id,
                "status": status_text,
            });
            if let Some(arguments) = &arguments {
                break_payload["arguments"] = arguments.clone();
            }
            if !running {
                let mut result_payload = json!({
                    "callId": tool_call_id,
                    "toolName": name,
                    "status": status_text,
                });
                if let Some(result) = result {
                    result_payload["result"] = result;
                }
                if let Some(error) = error {
                    result_payload["error"] = serde_json::to_value(error).unwrap_or_default();
                }
                stream.pending = Some(("tool_result".to_owned(), result_payload.to_string()));
            }
            Some(("step_break".to_owned(), break_payload.to_string()))
        }
        RunEvent::ApprovalRequired {
            approval_id,
            run_id,
            tool_name,
            arguments,
            policy,
        } => Some((
            "approval".to_owned(),
            json!({
                "approvalId": approval_id,
                "runId": run_id.as_str(),
                "toolName": tool_name,
                "arguments": arguments,
                "policy": policy,
            })
            .to_string(),
        )),
        RunEvent::PluginToolCall {
            plugin_id,
            tool_name,
            tool_call_id,
            phase,
            success,
        } => Some((
            "plugin_tool_call".to_owned(),
            json!({
                "pluginId": plugin_id,
                "toolName": tool_name,
                "toolCallId": tool_call_id,
                "phase": phase.as_str(),
                "success": success,
            })
            .to_string(),
        )),
        RunEvent::QuestionAsked {
            question_id,
            run_id,
            questions,
        } => Some((
            "question".to_owned(),
            json!({
                "questionId": question_id,
                "runId": run_id.as_str(),
                "questions": questions,
            })
            .to_string(),
        )),
        RunEvent::Done {
            finish_reason,
            usage,
        } => {
            let mut payload = json!({
                "sessionId": stream.session_id,
                "runId": stream.run_id,
                "finishReason": finish_reason.as_str(),
            });
            if let Some(usage) = usage {
                payload["usage"] = json!({
                    "inputTokens": usage.input_tokens,
                    "outputTokens": usage.output_tokens
                });
            }
            Some(("done".to_owned(), payload.to_string()))
        }
        RunEvent::Error { error, trace_id } => {
            let mut payload = json!({
                "code": error.code().as_str(),
                "message": error.message(),
            });
            if let Some(trace_id) = trace_id {
                payload["traceId"] = json!(trace_id);
            }
            Some(("error".to_owned(), payload.to_string()))
        }
    }
}

fn budget_exceeded_data(budget: usize) -> String {
    json!({
        "code": ErrorCode::StreamBudgetExceeded.as_str(),
        "message": format!("stream output limited to {budget} bytes"),
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use axum::response::IntoResponse;
    use dsh_case::EventSink;
    use dsh_domain::{FinishReason, RunEvent, ToolCallStatus};
    use dsh_types::{AgentId, RunId, SessionId};

    use super::*;
    use crate::sse::channel;

    async fn collect(rx: UnboundedReceiver<RunEvent>, budget: usize) -> Vec<(String, u64, String)> {
        let response = desktop_response_with_budget(rx, budget).into_response();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let text = String::from_utf8(bytes.to_vec()).expect("utf8");
        text.split("\n\n")
            .filter(|block| !block.trim().is_empty())
            .map(|block| {
                let mut name = String::new();
                let mut id = 0;
                let mut data = String::new();
                for line in block.lines() {
                    if let Some(value) = line.strip_prefix("event: ") {
                        name = value.to_owned();
                    } else if let Some(value) = line.strip_prefix("id: ") {
                        id = value.trim().parse().expect("numeric id");
                    } else if let Some(value) = line.strip_prefix("data: ") {
                        data = value.to_owned();
                    }
                }
                (name, id, data)
            })
            .collect()
    }

    fn started() -> RunEvent {
        RunEvent::Started {
            agent_id: AgentId::parse("agent-1").expect("agent"),
            session_id: SessionId::parse("sess-1").expect("session"),
            run_id: RunId::parse("run-1").expect("run"),
        }
    }

    #[tokio::test]
    async fn maps_meta_chunk_and_done() {
        let (sink, rx) = channel();
        sink.emit(started());
        sink.emit(RunEvent::Chunk {
            message_id: "msg-1".to_owned(),
            delta: "hi".to_owned(),
        });
        sink.emit(RunEvent::Done {
            finish_reason: FinishReason::Stop,
            usage: None,
        });
        drop(sink);

        let events = collect(rx, 4096).await;
        assert_eq!(
            events
                .iter()
                .map(|event| event.0.as_str())
                .collect::<Vec<_>>(),
            vec!["meta", "chunk", "done"]
        );
        let meta: serde_json::Value = serde_json::from_str(&events[0].2).expect("meta");
        assert_eq!(meta["sessionId"], "sess-1");
        assert_eq!(meta["runId"], "run-1");
        assert_eq!(meta["agentId"], "agent-1");
        let chunk: serde_json::Value = serde_json::from_str(&events[1].2).expect("chunk");
        assert_eq!(chunk["content"], "hi");
        let done: serde_json::Value = serde_json::from_str(&events[2].2).expect("done");
        assert_eq!(done["sessionId"], "sess-1");
        assert_eq!(done["finishReason"], "stop");
    }

    #[tokio::test]
    async fn completed_tool_emits_step_break_then_result() {
        let (sink, rx) = channel();
        sink.emit(started());
        sink.emit(RunEvent::ToolCall {
            tool_call_id: "call-1".to_owned(),
            name: "clock".to_owned(),
            status: ToolCallStatus::Started,
            arguments: Some(serde_json::json!({"tz": "UTC"})),
            result: None,
            error: None,
        });
        sink.emit(RunEvent::ToolCall {
            tool_call_id: "call-1".to_owned(),
            name: "clock".to_owned(),
            status: ToolCallStatus::Completed,
            arguments: Some(serde_json::json!({"tz": "UTC"})),
            result: Some(serde_json::json!({"now": "2026-11-29T00:00:00Z"})),
            error: None,
        });
        sink.emit(RunEvent::Done {
            finish_reason: FinishReason::Stop,
            usage: None,
        });
        drop(sink);

        let events = collect(rx, 65536).await;
        assert_eq!(
            events
                .iter()
                .map(|event| event.0.as_str())
                .collect::<Vec<_>>(),
            vec!["meta", "step_break", "step_break", "tool_result", "done"]
        );
        let running: serde_json::Value = serde_json::from_str(&events[1].2).expect("running");
        assert_eq!(running["status"], "running");
        assert_eq!(running["callId"], "call-1");
        let result: serde_json::Value = serde_json::from_str(&events[3].2).expect("result");
        assert_eq!(result["status"], "success");
        assert_eq!(result["result"]["now"], "2026-11-29T00:00:00Z");
    }

    #[tokio::test]
    async fn approval_required_emits_approval_event() {
        let (sink, rx) = channel();
        sink.emit(started());
        sink.emit(RunEvent::ApprovalRequired {
            approval_id: "apv-1".to_owned(),
            run_id: RunId::parse("run-1").expect("run"),
            tool_name: "read_file".to_owned(),
            arguments: serde_json::json!({"path": "/tmp/a"}),
            policy: "approve".to_owned(),
        });
        sink.emit(RunEvent::Done {
            finish_reason: FinishReason::Stop,
            usage: None,
        });
        drop(sink);

        let events = collect(rx, 65536).await;
        assert_eq!(
            events
                .iter()
                .map(|event| event.0.as_str())
                .collect::<Vec<_>>(),
            vec!["meta", "approval", "done"]
        );
        let approval: serde_json::Value = serde_json::from_str(&events[1].2).expect("approval");
        assert_eq!(approval["approvalId"], "apv-1");
        assert_eq!(approval["runId"], "run-1");
        assert_eq!(approval["toolName"], "read_file");
        assert_eq!(approval["arguments"]["path"], "/tmp/a");
        assert_eq!(approval["policy"], "approve");
    }

    #[tokio::test]
    async fn question_asked_emits_question_event() {
        let (sink, rx) = channel();
        sink.emit(started());
        sink.emit(RunEvent::QuestionAsked {
            question_id: "qst-1".to_owned(),
            run_id: RunId::parse("run-1").expect("run"),
            questions: vec![dsh_types::QuestionItem {
                id: "q1".to_owned(),
                question: "继续执行？".to_owned(),
                header: Some("确认".to_owned()),
                options: Some(vec![dsh_types::QuestionOption {
                    label: "是".to_owned(),
                    description: None,
                }]),
                multi_select: false,
            }],
        });
        sink.emit(RunEvent::Done {
            finish_reason: FinishReason::Stop,
            usage: None,
        });
        drop(sink);

        let events = collect(rx, 65536).await;
        assert_eq!(
            events
                .iter()
                .map(|event| event.0.as_str())
                .collect::<Vec<_>>(),
            vec!["meta", "question", "done"]
        );
        let question: serde_json::Value = serde_json::from_str(&events[1].2).expect("question");
        assert_eq!(question["questionId"], "qst-1");
        assert_eq!(question["runId"], "run-1");
        assert_eq!(question["questions"][0]["id"], "q1");
        assert_eq!(question["questions"][0]["question"], "继续执行？");
        assert_eq!(question["questions"][0]["multiSelect"], false);
        assert_eq!(question["questions"][0]["options"][0]["label"], "是");
    }

    #[tokio::test]
    async fn plugin_tool_call_emits_plugin_event() {
        let (sink, rx) = channel();
        sink.emit(started());
        sink.emit(RunEvent::PluginToolCall {
            plugin_id: "demo".to_owned(),
            tool_name: "plugin__demo__now".to_owned(),
            tool_call_id: "call-plugin-1".to_owned(),
            phase: dsh_domain::PluginEventPhase::Start,
            success: None,
        });
        sink.emit(RunEvent::PluginToolCall {
            plugin_id: "demo".to_owned(),
            tool_name: "plugin__demo__now".to_owned(),
            tool_call_id: "call-plugin-1".to_owned(),
            phase: dsh_domain::PluginEventPhase::Result,
            success: Some(true),
        });
        sink.emit(RunEvent::Done {
            finish_reason: FinishReason::Stop,
            usage: None,
        });
        drop(sink);

        let events = collect(rx, 65536).await;
        assert_eq!(
            events
                .iter()
                .map(|event| event.0.as_str())
                .collect::<Vec<_>>(),
            vec!["meta", "plugin_tool_call", "plugin_tool_call", "done"]
        );
        let start: serde_json::Value = serde_json::from_str(&events[1].2).expect("start");
        assert_eq!(start["pluginId"], "demo");
        assert_eq!(start["toolName"], "plugin__demo__now");
        assert_eq!(start["toolCallId"], "call-plugin-1");
        assert_eq!(start["phase"], "start");
        assert!(start["success"].is_null());
        let result: serde_json::Value = serde_json::from_str(&events[2].2).expect("result");
        assert_eq!(result["phase"], "result");
        assert_eq!(result["success"], true);
    }

    #[tokio::test]
    async fn budget_exceeded_ends_with_single_error() {
        let (sink, rx) = channel();
        sink.emit(started());
        sink.emit(RunEvent::Chunk {
            message_id: "msg-1".to_owned(),
            delta: "0123456789".to_owned(),
        });
        drop(sink);
        let events = collect(rx, 10).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "error");
        let payload: serde_json::Value = serde_json::from_str(&events[0].2).expect("error");
        assert_eq!(payload["code"], ErrorCode::StreamBudgetExceeded.as_str());
    }
}
