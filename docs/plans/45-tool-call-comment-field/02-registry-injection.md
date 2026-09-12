# 步骤 2：tool_specs 集中注入 comment

> 文件：`src/agent/tool/registry.rs`
> 依赖：[步骤 1](./01-comment-helper.md)

---

## 目标

在 `ToolRegistry::tool_specs()` 构造 `ToolSpec` 时，对每个工具的 schema 调用 `inject_comment`，使注入 LLM 的 tools 参数对所有工具（内置 + 技能 + MCP）统一带上 comment 字段（豁免集除外）。

---

## 模块结构

```
src/agent/tool/
├── trait.rs        ← 步骤 1：COMMENT_FIELD / EXEMPT_COMMENT_TOOLS / inject_comment
├── registry.rs     ← 本步骤：tool_specs() 内调用 inject_comment
└── mod.rs          ←（不变）
```

---

## 核心定义

```rust
/// 返回所有工具的（name, description, schema）三元组（按名称排序）
///
/// 每个 spec 的 schema 均经 `inject_comment` 注入统一 comment 字段（豁免集除外，ADR-045）。
pub fn tool_specs(&self) -> Vec<ToolSpec> {
    // let mut specs: Vec<ToolSpec> = tools.values().map(...) {...}  （既有逻辑）
    // for spec in &mut specs { inject_comment(&mut spec.schema, &spec.name); }
    // specs.sort_by(...)
    // specs
}
```

---

## 调用关系

```
Provider.chat / chat_stream（loop_engine.rs:1082）
        │  tools: self.registry.tool_specs()
        ▼
ToolRegistry::tool_specs()
        │  name + description + schema（t.schema() 克隆）
        ▼  inject_comment(&mut spec.schema, &spec.name)
        ▼
ToolSpec { name, description, schema(+comment) }  →  Provider 注入 LLM tools 参数
```

---

## 设计要点

1. **单一注入点覆盖三类工具**：`tool_specs()` 是注入 LLM tools 参数的**唯一**汇聚出口（loop_engine.rs:1082），在此注入可同时覆盖内置 / 技能（activate_skill、run_skill_script）/ MCP（McpTool），无需逐个改各工具 schema 定义。
2. **执行逻辑零改动**：内置 / 技能工具的 `call` 只按名从 `args` 取参，多余字段（含 comment）天然被忽略，不碰任何工具实现。
3. **豁免命中**：`inject_comment` 内部按 `spec.name` 校验豁免集，`finish`/`ask_user`/`activate_skill` 的 schema 保持原样下发。
4. **不影响 registry 存储**：注入发生在 `tool_specs()` 返回的克隆上，`tools` 内存储的原始 `Arc<dyn Tool>` 及其 `schema()` 不变，registry 查找 / 执行路径零感知。