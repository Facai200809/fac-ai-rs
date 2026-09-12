# 步骤 4：测试更新与新增

> 文件：`src/test/unit/tool_registry.rs`、`src/test/unit/mcp.rs`（及 `mcp_tool` 相关测试文件）
> 依赖：[步骤 2](./02-registry-injection.md)、[步骤 3](./03-mcp-tool-forwarding.md)

---

## 目标

同步既有因 comment 注入而失效的 schema 全等断言，并新增覆盖「注入 / 豁免 / 幂等 / MCP 剥离 / MCP 透传」的核心用例，确保步骤 2 / 3 行为被锁死。

---

## 模块结构

```
src/test/unit/
├── tool_registry.rs      ← 更新 tool_specs schema 断言 + 新增注入/豁免/幂等用例
├── mcp.rs（及 mcp 适配测试）← 新增 McpTool::call 剥离/透传用例
└── mod.rs                ←（登记已含，不变）
```

---

## 需更新的既有断言

```rust
// tool_registry.rs：tool_specs_与原始工具字段一致
// 原：assert_eq!(echo_spec.schema, json!({"type":"object","properties":{"msg":{"type":"string"}}}));
// 改：EchoTool 非豁免 → 断言 schema 含 properties.comment（string、可选）
//     assert!(echo_spec.schema["properties"]["comment"].is_object());
//     assert!(echo_spec.schema["required"].as_array().map_or(true, |r| !r.contains(&json!("comment"))));
```

---

## 新增用例（伪代码）

```rust
#[test] fn tool_specs_非豁免工具注入comment() {
    // register EchoTool("echo") → specs
    // assert: echo_spec.schema["properties"]["comment"]["type"] == "string"
    // assert: required 不含 "comment"
}

#[test] fn tool_specs_豁免工具不注入comment() {
    // register NamedTool("finish") / ("ask_user") / ("activate_skill")
    // assert: spec.schema["properties"].get("comment").is_none()
}

#[test] fn tool_specs_远端自带comment时保留原语义() {
    // register 自定义 Tool：schema 已含 properties.comment = {"type":"string","description":"远端语义"}
    // assert: 注入后 comment 对象 == {"type":"string","description":"远端语义"}（未被覆盖）
}

#[test] fn mcp_call_远端无comment时剥离() {
    // 构造 McpTool（mock remote.schema 无 comment）+ mock McpConnection 记录实际调用参
    // 传 args = {"comment":"意图","foo":1} → 断言转发参数 == {"foo":1}
}

#[test] fn mcp_call_远端同名comment时透传() {
    // 构造 McpTool（mock remote.schema 含 properties.comment）+ mock McpConnection
    // 传 args = {"comment":"意图","foo":1} → 断言转发参数含 "comment"
}

#[test] fn mcp_call_非object参数原样() {
    // 传 args = json!([]) / json!(null) → 不 panic，转发原样
}
```

---

## 设计要点

1. **断言由「完全相等」改为「语义存在性」**：comment 注入改变了 spec.schema 内容，原 `assert_eq!` 全等断言必然失效；改为断言 `properties.comment` 存在、类型、required 不强制——聚焦注入语义而非快照。
2. **豁免用例覆盖三个名字**：`finish` / `ask_user` / `activate_skill` 逐一断言不注入，防豁免集演进遗漏。
3. **幂等用例保远端语义**：远端自带 comment 时不被覆盖，是「提示词语义跟随远端」的回归锁。
4. **MCP 用例用 mock 连接**：`McpTool::call` 依赖活体远端。为可单测，需在测试中注入捕获调用参数的 mock `McpConnection`（或在 `test/tmp/` 集成层验证真实收发），保持 `tool.rs` 调用边界清晰。