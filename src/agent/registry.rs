//! 工具注册中心
//!
//! [`ToolRegistry`] 管理所有可用工具（内置 + 未来 MCP/A2A 适配）。
//! LoopEngine 通过 Registry 查找和调度工具，不直接持有具体工具实例。
//! `tool_specs()` 返回的 [`ToolSpec`] 供 Provider 层注入 LLM 的 tools 参数，
//! 不暴露执行逻辑。

use crate::agent::tool::Tool;
use std::collections::HashMap;
use std::sync::Arc;
use tracing::warn;

/// 工具规格——传递给 LLM 的工具描述（不含执行逻辑）
///
/// 由 [`ToolRegistry::tool_specs`] 生成，供 Provider 层注入 LLM 的 tools 参数。
/// [`ToolSpec`] 与 [`Tool`] trait 分离：前者只承载 name + description + schema，
/// 让 Provider 层无需接触 [`Tool`] 的执行逻辑。
#[derive(Debug, Clone)]
pub struct ToolSpec {
    /// 工具名称
    pub name: String,
    /// 工具描述
    pub description: String,
    /// 参数 JSON Schema
    pub schema: serde_json::Value,
}

/// 工具注册中心
///
/// 所有工具（内置、MCP 适配、A2A 适配）注册到此，
/// LoopEngine 通过名称查找工具，不关心工具来源。
///
/// 内部以 `name → Arc<dyn Tool>` 存储，[`Arc`] 共享所有权：
/// 工具可能是有状态的（如持有 HTTP 连接池），用 Arc 避免重复构造，
/// 多 session 共享同一工具实例。
#[derive(Default)]
pub struct ToolRegistry {
    /// name → 工具实例（Arc 共享所有权）
    tools: HashMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    /// 创建空注册表
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册工具
    ///
    /// 以 [`Tool::name`] 作为 key。重复 name 覆盖（并记录 `warn` 日志），
    /// 便于调试 MCP 工具与内置工具重名的场景。
    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        let name = tool.name().to_string();
        if self.tools.contains_key(&name) {
            warn!(tool = %name, "工具名称重复，覆盖已有注册");
        }
        self.tools.insert(name, tool);
    }

    /// 按名称查找工具
    pub fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        self.tools.get(name)
    }

    /// 列出所有工具名称（按字典序排序，保证确定性）
    pub fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.tools.keys().map(|s| s.as_str()).collect();
        names.sort_unstable();
        names
    }

    /// 返回所有工具的（name, description, schema）三元组（按名称排序）
    ///
    /// 供 Provider 层注入 LLM 的 tools 参数。
    pub fn tool_specs(&self) -> Vec<ToolSpec> {
        let mut specs: Vec<ToolSpec> = self
            .tools
            .values()
            .map(|t| ToolSpec {
                name: t.name().to_string(),
                description: t.description().to_string(),
                schema: t.schema(),
            })
            .collect();
        specs.sort_by(|a, b| a.name.cmp(&b.name));
        specs
    }

    /// 工具数量
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}
