//! `ToolRegistry` 工具注册中心（步骤 2）单元测试。
//!
//! 聚焦纯逻辑：
//! - 注册 / 查找 / 覆盖去重
//! - `names()` / `tool_specs()` 排序确定性
//! - `len` / `is_empty` 边界

use crate::agent::tool::{Tool, ToolContext, ToolRegistry};
use crate::shared::schema::chat::ToolResult;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

// ── mock 工具 ─────────────────────────────────────────────

/// mock 工具：返回固定名称、描述、schema
struct EchoTool;

#[async_trait::async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }
    fn description(&self) -> &str {
        "回显输入"
    }
    fn schema(&self) -> serde_json::Value {
        json!({"type": "object", "properties": {"msg": {"type": "string"}}})
    }
    async fn call(&self, args: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::ok("call_mock", args.to_string())
    }
}

/// mock 工具：名称 write，未覆盖 read_only（验证默认 false）
struct WriteTool;

#[async_trait::async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }
    fn description(&self) -> &str {
        "写入数据"
    }
    fn schema(&self) -> serde_json::Value {
        json!({"type": "object"})
    }
    async fn call(&self, _args: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::ok("call_mock", "written")
    }
}

/// mock 工具：可指定 name，用于覆盖去重测试
struct NamedTool {
    tool_name: &'static str,
}

#[async_trait::async_trait]
impl Tool for NamedTool {
    fn name(&self) -> &str {
        self.tool_name
    }
    fn description(&self) -> &str {
        "可命名工具"
    }
    fn schema(&self) -> serde_json::Value {
        json!({})
    }
    async fn call(&self, _args: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        ToolResult::ok("call_mock", "ok")
    }
}

fn mock_ctx() -> ToolContext {
    ToolContext {
        session_id: "s1".into(),
        conversation_id: Some(1),
        tenant_id: 1,
        user_id: 1,
        workspace: PathBuf::from("/tmp/ws"),
        batch: 0,
        turn: 1,
        skills: None,
    }
}

// ── 空注册表 ──────────────────────────────────────────────

#[test]
fn 空注册表_is_empty为true_len为0() {
    let registry = ToolRegistry::new();
    assert!(registry.is_empty());
    assert_eq!(registry.len(), 0);
}

#[test]
fn 空注册表_names为空() {
    let registry = ToolRegistry::new();
    assert!(registry.names().is_empty());
}

#[test]
fn 空注册表_tool_specs为空() {
    let registry = ToolRegistry::new();
    assert!(registry.tool_specs().is_empty());
}

// ── 注册与查找 ────────────────────────────────────────────

#[test]
fn 注册单工具后可按名查找() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    assert!(registry.get("echo").is_some());
}

#[test]
fn 查找不存在的工具返回空() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    assert!(registry.get("not_exist").is_none());
}

#[test]
fn 注册后len正确() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    assert_eq!(registry.len(), 1);
    assert!(!registry.is_empty());
}

#[test]
fn 注册多个工具后len正确() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    registry.register(Arc::new(WriteTool));
    assert_eq!(registry.len(), 2);
}

// ── 重复注册覆盖 ──────────────────────────────────────────

#[test]
fn 重复注册同名工具_覆盖且len不变() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    // 用不同实例覆盖同名
    registry.register(Arc::new(NamedTool { tool_name: "echo" }));
    assert_eq!(registry.len(), 1, "覆盖后数量应保持 1");
    assert!(registry.get("echo").is_some());
}

#[tokio::test]
async fn 重复注册后查找到的是最新实例() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    registry.register(Arc::new(NamedTool { tool_name: "echo" }));

    let ctx = mock_ctx();
    let tool = registry.get("echo").unwrap();
    let result = tool.call(json!({}), &ctx).await;
    // NamedTool.call 返回固定 "ok"，EchoTool 返回 args 字符串
    assert_eq!(result.content, "ok");
}

// ── names 排序 ────────────────────────────────────────────

#[test]
fn names按字典序排序() {
    let mut registry = ToolRegistry::new();
    // 故意逆序注册
    registry.register(Arc::new(WriteTool)); // "write"
    registry.register(Arc::new(EchoTool)); // "echo"
    let names = registry.names();
    assert_eq!(names, vec!["echo", "write"]);
}

// ── tool_specs ───────────────────────────────────────────

#[test]
fn tool_specs包含所有工具且按名排序() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(WriteTool)); // "write"
    registry.register(Arc::new(EchoTool)); // "echo"

    let specs = registry.tool_specs();
    assert_eq!(specs.len(), 2);
    assert_eq!(specs[0].name, "echo");
    assert_eq!(specs[1].name, "write");
}

#[test]
fn tool_specs_描述字段正确() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));

    let specs = registry.tool_specs();
    assert_eq!(specs[0].description, "回显输入");
}

#[test]
fn tool_specs_schema字段正确() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));

    let specs = registry.tool_specs();
    assert_eq!(specs[0].schema["type"], "object");
    assert!(specs[0].schema["properties"].is_object());
}

#[test]
fn tool_specs_与原始工具字段一致() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    registry.register(Arc::new(WriteTool));

    let specs = registry.tool_specs();
    // 每个 spec 的三字段都来自对应 Tool 实现
    let echo_spec = specs.iter().find(|s| s.name == "echo").unwrap();
    assert_eq!(echo_spec.description, "回显输入");
    assert_eq!(echo_spec.schema, json!({"type": "object", "properties": {"msg": {"type": "string"}}}));

    let write_spec = specs.iter().find(|s| s.name == "write").unwrap();
    assert_eq!(write_spec.schema, json!({"type": "object"}));
}

// ── 通过 registry 调用工具执行 ───────────────────────────

#[tokio::test]
async fn 通过registry查找的工具可正常执行() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));

    let ctx = mock_ctx();
    let tool = registry.get("echo").unwrap();
    let result = tool.call(json!({"msg": "hi"}), &ctx).await;
    assert!(!result.is_error);
    assert!(result.content.contains("hi"));
}
