# 步骤 1：comment 字段常量与注入 helper

> 文件：`src/agent/tool/trait.rs`（伴 `mod.rs` 登记）
> 依赖：无（基础定义）

---

## 目标

定义 comment 字段的语义常量、豁免工具集合，以及向工具 schema 幂等注入 comment 的统一 helper，供「步骤 2 集中注入」与「步骤 3 MCP 透传判定」共用。

---

## 模块结构

```
src/agent/tool/
├── trait.rs        ← 新增 COMMENT_FIELD 常量 + EXEMPT_COMMENT_TOOLS 集合 + inject_comment 函数
├── mod.rs          ← 登记继承（helper 随 trait_def 已 pub，无需额外暴露）
└── registry.rs     ← 步骤 2 调用
```

---

## 核心定义

```rust
/// comment 字段名——所有工具（豁免集除外）注入的参数 schema 字段，AI 说明本次调用意图
pub const COMMENT_FIELD: &str = "comment";

/// 豁免工具集合——意图已自解释，不注入 comment（ADR-045）
pub const EXEMPT_COMMENT_TOOLS: [&str; 3] = ["finish", "ask_user", "activate_skill"];

/// 向工具参数 schema 幂等注入 comment 字段
///
/// - 豁免工具 / 非 object schema：原样返回，不注入
/// - schema 已自带同名 comment：保留原语义，不覆盖
/// - 其余：向 properties.comment 注入可选 string 字段（不进 required）
/// `link:` `serde_json::Value` 可变入参，就地修改并返回
pub fn inject_comment(schema: &mut serde_json::Value, tool_name: &str) {
    // { ... }
}
```

---

## 调用关系

```
tool_specs()（registry.rs，步骤 2）
        │
        ▼
inject_comment(&mut spec.schema, &spec.name)   ← 就地注入；trait.rs 内定义
        │
        ├── EXEMPT_COMMENT_TOOLS.contains(name) ──► 不注入
        └── properties 已含 comment ───────────────► 保留原语义
            否则 ──► 注入 { type:"string", description:"说明本次调用..." }（不进 required）
```

---

## 设计要点

1. **字段名与描述统一**：`COMMENT_FIELD` / `COMMENT_DESC` 常量收口为单一事实源，避免 14+ 处手写不一致。
2. **豁免集合作用域**：豁免按「工具名」判断，限定 `finish`/`ask_user`/`activate_skill`；MCP 工具名（`mcp__...`）永不命中豁免，天然统一纳入。
3. **幂等语义**：注入前检查 `properties` 是否已含 `comment`——若远端 schema 自带同名参数，保留其原 description（ADR-045「提示词语义跟随远端」），既不过写也不叠加。
4. **就地修改而非返回新值**：避开 clone 开销，调用方直接持有变更后的 spec.schema；helper 保持纯函数性质（仅改入参）便于单测。
5. **非 object schema 兜底**：`schema` 若非 `{type:"object"}`（如空 `{}` 或数组），不 panic，直接跳过——兼容 mock / 极简 schema 工具。