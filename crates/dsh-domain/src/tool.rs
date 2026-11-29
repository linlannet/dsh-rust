//! 工具端口。

use dsh_types::{Error, JsonValue, ToolDescriptor};

use crate::model::BoxFuture;

/// Agent 可调用工具。
pub trait Tool: Send + Sync {
    /// 跨进程描述。
    fn descriptor(&self) -> ToolDescriptor;

    /// 同步执行工具；参数与结果均为 JSON。
    fn call(&self, arguments: JsonValue) -> Result<JsonValue, Error>;

    /// 异步执行入口。
    ///
    /// 返回 `None` 表示该工具只支持同步 `call`，调用方应以 `spawn_blocking`
    /// 执行；返回 `Some` 时调用方直接 await，避免阻塞异步运行时。
    fn call_async<'a>(
        &'a self,
        _arguments: JsonValue,
    ) -> Option<BoxFuture<'a, Result<JsonValue, Error>>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::task::{Context, Poll, Waker};

    use dsh_types::{ErrorCode, JsonSchema};

    use super::*;

    struct SyncTool;

    impl Tool for SyncTool {
        fn descriptor(&self) -> ToolDescriptor {
            ToolDescriptor::new("sync_tool", "同步工具", JsonSchema::empty_object())
        }

        fn call(&self, arguments: JsonValue) -> Result<JsonValue, Error> {
            Ok(arguments)
        }
    }

    struct AsyncOnlyTool;

    impl Tool for AsyncOnlyTool {
        fn descriptor(&self) -> ToolDescriptor {
            ToolDescriptor::new("async_tool", "异步工具", JsonSchema::empty_object())
        }

        fn call(&self, _arguments: JsonValue) -> Result<JsonValue, Error> {
            Err(Error::new(ErrorCode::Internal, "use call_async"))
        }

        fn call_async<'a>(
            &'a self,
            arguments: JsonValue,
        ) -> Option<BoxFuture<'a, Result<JsonValue, Error>>> {
            Some(Box::pin(async move { Ok(arguments) }))
        }
    }

    #[test]
    fn sync_tool_has_no_async_entry() {
        assert!(SyncTool.call_async(JsonValue::Null).is_none());
    }

    #[test]
    fn async_tool_runs_through_async_entry() {
        let mut future = AsyncOnlyTool
            .call_async(JsonValue::from("payload"))
            .expect("async entry");
        let mut context = Context::from_waker(Waker::noop());
        let polled = future.as_mut().poll(&mut context);
        let Poll::Ready(result) = polled else {
            panic!("future should be ready");
        };
        assert_eq!(result.expect("ok"), JsonValue::from("payload"));
    }
}
