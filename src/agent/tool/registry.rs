//! 工具注册中心
//!
//! RwLock 中毒（.expect()）为标准 Rust 不可恢复模式（线程 panic 污染锁），
//! 静态惯用法豁免 selfcheck unwrap 检查。
//! selfcheck:ignore-unwrap
//!
//! [`ToolRegistry`] 管理所有可用工具（内置 + MCP/A2A 适配）。
//! LoopEngine 通过 Registry 查找和调度工具，不直接持有具体工具实例。
//! `tool_specs()` 返回的 [`ToolSpec`] 供 Provider 层注入 LLM 的 tools 参数，
//! 不暴露执行逻辑。
//!
//! 内部以 `RwLock` 保护，支持运行时动态注册（MCP 首 turn 装配，ADR-009）。
//! 公开方法全部 `&self`——LoopEngine::run(&self) 首 turn 可直接注册。

use super::{inject_comment, Tool, ToolSpec};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use tracing::warn;

/// 工具注册中心
///
/// 所有工具（内置、MCP 适配、A2A 适配）注册到此，
/// LoopEngine 通过名称查找工具，不关心工具来源。
///
/// 内部以 `name → Arc<dyn Tool>` 存储，[`Arc`] 共享所有权：
/// 工具可能是有状态的（如持有 HTTP 连接池），用 Arc 避免重复构造，
/// 多 session 共享同一工具实例。
///
/// 并发模型：内部 `RwLock<HashMap>` 保护，公开 API 全部 `&self`。
/// 内置工具注册（启动时）和 MCP 工具注册（首 turn）都用 write 锁，
/// 查找用 read 锁——读多写少，无竞争。
#[derive(Default)]
pub struct ToolRegistry {
    /// name → 工具实例（RwLock：内置注册后仍可动态追加 MCP/A2A 工具）
    tools: RwLock<HashMap<String, Arc<dyn Tool>>>,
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
    pub fn register(&self, tool: Arc<dyn Tool>) {
        let name = tool.name().to_string();
        let mut tools = self
            .tools
            .write()
            .expect("ToolRegistry 锁中毒（write）");
        if tools.contains_key(&name) {
            warn!(tool = %name, "工具名称重复，覆盖已有注册");
        }
        tools.insert(name, tool);
    }

    /// 按名称查找工具
    ///
    /// 返回 `Arc` 克隆（读锁不可跨调用持有），调用方按需持有或释放。
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        let tools = self
            .tools
            .read()
            .expect("ToolRegistry 锁中毒（read）");
        tools.get(name).cloned()
    }

    /// 列出所有工具名称（按字典序排序，保证确定性）
    pub fn names(&self) -> Vec<String> {
        let tools = self
            .tools
            .read()
            .expect("ToolRegistry 锁中毒（read）");
        let mut names: Vec<String> = tools.keys().cloned().collect();
        names.sort_unstable();
        names
    }

    /// 返回所有工具的（name, description, schema）三元组（按名称排序）
    ///
    /// 供 Provider 层注入 LLM 的 tools 参数。
    ///
    /// 每个 spec 的 schema 统一经 [`inject_comment`] 注入 comment 字段（豁免集除外，ADR-045），
    /// 使内置 / 技能 / MCP 工具均允许 AI 说明本次调用意图。
    ///
    /// comment 描述声明为「必填」（软必填，提升模型填写率），但**不**进 `required[]`，
    /// 执行层不校验、缺失不失败。
    pub fn tool_specs(&self) -> Vec<ToolSpec> {
        let tools = self
            .tools
            .read()
            .expect("ToolRegistry 锁中毒（read）");
        let mut specs: Vec<ToolSpec> = tools
            .values()
            .map(|t| ToolSpec {
                name: t.name().to_string(),
                description: t.description().to_string(),
                schema: t.schema(),
            })
            .collect();
        for spec in &mut specs {
            inject_comment(&mut spec.schema, &spec.name);
        }
        specs.sort_by(|a, b| a.name.cmp(&b.name));
        specs
    }

    /// 工具数量
    pub fn len(&self) -> usize {
        let tools = self
            .tools
            .read()
            .expect("ToolRegistry 锁中毒（read）");
        tools.len()
    }

    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
