//! 工具注册表。
//!
//! 从 `dsh-case` 上移至领域层，使 `dsh-plugin-host` 能在不反向依赖
//! `dsh-case` 的前提下动态注册/注销插件工具。内部用 `std::sync::Mutex`
//! 提供内部可变性，临界区只做 map 操作、不跨 await，可安全共享为 `Arc<ToolRegistry>`。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use dsh_types::{Error, ErrorCode, JsonValue, ToolDescriptor};

use crate::tool::Tool;

/// 按名称注册的工具集合，目录按名称稳定排序。
#[derive(Default)]
pub struct ToolRegistry {
    tools: Mutex<BTreeMap<String, Arc<dyn Tool>>>,
}

impl ToolRegistry {
    /// 注册工具；同名覆盖。
    pub fn register(&self, tool: Arc<dyn Tool>) {
        let name = tool.descriptor().name;
        self.tools
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(name, tool);
    }

    /// 注销工具；不存在时无操作。返回是否实际移除。
    pub fn unregister(&self, name: &str) -> bool {
        self.tools
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(name)
            .is_some()
    }

    /// 按名称查找。
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(name)
            .cloned()
    }

    /// 返回稳定排序的工具目录。
    pub fn descriptors(&self) -> Vec<ToolDescriptor> {
        self.tools
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .map(|tool| tool.descriptor())
            .collect()
    }

    /// 工具数量。
    pub fn len(&self) -> usize {
        self.tools
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.tools
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty()
    }

    /// 执行工具；未知工具返回 `invalid_request`。
    pub fn call(&self, name: &str, arguments: JsonValue) -> Result<JsonValue, Error> {
        let tool = self.get(name).ok_or_else(|| {
            Error::new(ErrorCode::InvalidRequest, format!("unknown tool: {name}"))
        })?;
        tool.call(arguments)
    }
}
