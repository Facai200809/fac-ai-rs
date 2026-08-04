# 步骤 2：ToolRegistry 工具注册中心

> 文件：`src/agent/tool/registry.rs`
> 依赖：[步骤 1](./01-core-types.md)（Tool trait + ToolSpec）

---

## 目标

提供一个统一的工具注册表，管理所有可用工具（内置 + 未来 MCP/A2A）。LoopEngine 通过 Registry 查找和调度工具，不直接持有具体工具实例。

---

## 模块结构

```
src/agent/tool/
├── trait.rs       ← 步骤 1（Tool trait + ToolSpec）
└── registry.rs    ← 步骤 2（ToolRegistry）
```

### 现状 → 目标迁移

> ✅ **本步骤已实现**，实现时按以下路径迁移：
>
> | 内容 | 现状位置 | 目标位置 | 动作 |
> |------|---------|---------|------|
> | `ToolSpec` | `src/agent/registry.rs` | `src/agent/tool/trait.rs` | 与步骤 1 同侧（由步骤 1 负责搬迁） |
> | `ToolRegistry` | `src/agent/registry.rs` | `src/agent/tool/registry.rs` | 整体移入 tool/ 下 |
>
> - 迁移后 `agent/mod.rs` 删除 `pub mod registry;`，改由 `tool/mod.rs` 声明 `pub mod registry;`
> - 外部访问路径从 `crate::agent::registry::ToolRegistry` 变为 `crate::agent::tool::ToolRegistry`（经 mod.rs re-export）
> - 同步更新 `registry.rs` 内 `use crate::agent::tool::Tool` 为 `use super::Tool`（同模块内）

---

## 2.1 ToolRegistry 结构

```rust
use crate::agent::tool::{Tool, ToolSpec};
use std::collections::HashMap;
use std::sync::Arc;

/// 工具注册中心
///
/// 所有工具（内置、MCP 适配、A2A 适配）注册到此，
/// LoopEngine 通过名称查找工具，不关心工具来源。
#[derive(Default)]
pub struct ToolRegistry {
    /// name → 工具实例（Arc 共享所有权）
    tools: HashMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    /// 创建空注册表
    pub fn new() -> Self { ... }

    /// 注册工具
    ///
    /// 重复 name 覆盖（并记录 warn 日志）。
    pub fn register(&mut self, tool: Arc<dyn Tool>) { ... }

    /// 按名称查找工具
    pub fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> { ... }

    /// 列出所有工具名称
    pub fn names(&self) -> Vec<&str> { ... }

    /// 返回所有工具的（name, description, schema）三元组
    /// ——供 Provider 层注入 LLM 的 tools 参数
    pub fn tool_specs(&self) -> Vec<ToolSpec> { ... }

    /// 工具数量
    pub fn len(&self) -> usize { ... }
    pub fn is_empty(&self) -> bool { ... }
}
```

> `ToolSpec` 定义在 `tool/trait.rs`（步骤 1），本步骤直接引用。
> `tool_specs()` 遍历注册表汇总各工具的规格供 Provider 注入 LLM。

---

## 2.2 调用关系

```
启动阶段：
  ToolRegistry::new()
    .register(Arc::new(ScriptTool::new(...)))     // 步骤7
    .register(Arc::new(ReadDataTool::new(...)))   // 步骤8
    .register(Arc::new(WebSearchTool::new(...)))  // 步骤8
    ...

运行阶段（LoopEngine 内）：
  ┌─────────────────────────────────────────────────┐
  │  LoopEngine 持有 &ToolRegistry                   │
  │                                                   │
  │  1. registry.tool_specs()  → Provider 注入 LLM   │
  │  2. LLM 返回 ToolCall                            │
  │  3. registry.get(call.name) → &Arc<dyn Tool>     │
  │  4. tool.call(args, ctx)   → ToolResult          │
  └─────────────────────────────────────────────────┘
```

---

## 2.3 设计要点

1. **`Arc<dyn Tool>` 共享所有权**：工具可能是有状态的（如持有 HTTP 连接池），用 Arc 避免重复构造，多 session 共享同一工具实例。

2. **ToolSpec 与 Tool 分离**：`tool_specs()` 只返回描述信息（name + description + schema），不暴露执行逻辑。这让 Provider 层注入 LLM 参数时无需接触 Tool trait。

3. **注册去重**：重复 name 覆盖并 `warn!` 日志，便于调试。MCP 工具和内置工具可能重名（如两个 `search`），需通过命名约定避免（如 `mcp__serverName__toolName`）。

4. **Registry 不做调度决策**：Registry 只存储和查找，调度策略（并行/串行）在 LoopEngine 中实现（步骤 6）。

---

## 2.4 伪代码：注册与查找

```rust
// 创建并填充注册表
// workspace 不再在构造时传入，运行时从 ToolContext 动态获取
let mut registry = ToolRegistry::new();
registry.register(Arc::new(ScriptTool::new(deno_path)));
registry.register(Arc::new(ReadDataTool));
registry.register(Arc::new(WebSearchTool::new(api_key)));
// 未来：registry.register(mcp_adapter.into_tool());

// LoopEngine 内查找
if let Some(tool) = registry.get(&tool_call.name) {
    let result = tool.call(tool_call.args, &ctx).await;
    // ctx.workspace 携带当前 conversation 的隔离路径
    // ...
}
```
