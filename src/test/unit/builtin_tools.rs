//! 内置工具集单元测试（步骤 8）
//!
//! 测试覆盖：
//! - ReadFileTool / WriteFileTool：文件读写、路径越界、截断、文件类型限制
//! - HttpRequestTool：域名白名单拒绝、参数校验
//! - WebFetchTool：url 参数校验
//! - MemoryReadTool / MemoryWriteTool：纯内存模式降级
//! - FinishTool / AskUserTool：is_terminal、参数校验
//! - register_builtin_tools：注册数量
//! - truncate_text：截断逻辑

use crate::agent::tool::builtin::control::{AskUserTool, FinishTool};
use crate::agent::tool::builtin::data::{
    EditFileTool, LsDirTool, ReadFileTool, WriteFileTool,
};
use crate::agent::tool::builtin::http::HttpRequestTool;
use crate::agent::tool::builtin::memory::{MemoryReadTool, MemoryWriteTool};
use crate::agent::tool::builtin::web::{WebFetchTool, WebSearchTool};
use crate::agent::tool::builtin::truncate_text;
use crate::agent::tool::builtin::register_builtin_tools;
use crate::agent::tool::{Tool, ToolContext, ToolRegistry};

use serde_json::json;
use std::path::PathBuf;

// ════════════════════════════════════════════════════════════════
// 辅助函数
// ════════════════════════════════════════════════════════════════

/// 创建测试用 ToolContext（workspace 指向给定路径）
fn make_ctx(workspace: PathBuf) -> ToolContext {
    ToolContext {
        session_id: "test_session".into(),
        conversation_id: None,
        tenant_id: 1,
        user_id: 1,
        workspace,
        batch: 0,
        turn: 1,
        skills: None,
    }
}

/// 创建临时 workspace 目录
fn make_temp_workspace() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mas_test_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("创建临时目录失败");
    dir
}

/// 清理临时 workspace
fn cleanup_workspace(dir: &PathBuf) {
    let _ = std::fs::remove_dir_all(dir);
}

// ════════════════════════════════════════════════════════════════
// ReadFileTool 测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn read_file读取已有文件() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::write(ws.join("data.json"), r#"{"key":"value"}"#).unwrap();

    let tool = ReadFileTool;
    let result = tool
        .call(json!({"path": "data.json"}), &ctx)
        .await;

    assert!(!result.is_error);
    assert!(result.content.contains(r#""key":"value""#));
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file文件不存在返回错误() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = ReadFileTool;
    let result = tool.call(json!({"path": "missing.txt"}), &ctx).await;

    assert!(result.is_error, "文件不存在应为 is_error");
    assert!(result.content.contains("读取失败"));
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file路径越界被拒绝() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = ReadFileTool;
    let result = tool.call(json!({"path": "../../../etc/passwd"}), &ctx).await;

    assert!(result.is_error, "路径越界应为 is_error");
    assert!(result.content.contains("越界"));
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file绝对路径被拒绝() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = ReadFileTool;
    let result = tool.call(json!({"path": "/etc/passwd"}), &ctx).await;

    assert!(result.is_error, "绝对路径应为 is_error");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file缺少path参数() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = ReadFileTool;
    let result = tool.call(json!({}), &ctx).await;

    assert!(result.is_error);
    assert!(result.content.contains("path"));
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file工作区内绝对路径允许() {
    // 路径自动拼接：workspace 前缀内的绝对路径可直接使用
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::write(ws.join("abs.txt"), "绝对路径内容").unwrap();

    let tool = ReadFileTool;
    let abs = ws.join("abs.txt");
    let result = tool
        .call(json!({ "path": abs.to_str().unwrap() }), &ctx)
        .await;

    assert!(!result.is_error, "workspace 内绝对路径应允许，实际：{}", result.content);
    assert!(result.content.contains("绝对路径内容"));
    cleanup_workspace(&ws);
}

// ════════════════════════════════════════════════════════════════
// LsDirTool 测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn ls_dir无参返回工作目录树() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::create_dir_all(ws.join("sub")).unwrap();
    std::fs::write(ws.join("a.txt"), "a").unwrap();
    std::fs::write(ws.join("sub/b.txt"), "b").unwrap();

    let tool = LsDirTool;
    let result = tool.call(json!({}), &ctx).await;

    assert!(!result.is_error, "ls_dir 不应失败，实际：{}", result.content);
    // 目录在前、文件在后，树形展示
    assert!(result.content.contains("sub/"), "应包含目录：{} ", result.content);
    assert!(result.content.contains("a.txt"), "应包含文件：{}", result.content);
    assert!(result.content.contains("b.txt"), "应包含子目录文件：{}", result.content);
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn ls_dir指定路径与深度() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::create_dir_all(ws.join("deep/l1/l2")).unwrap();
    std::fs::write(ws.join("deep/l1/l2/x.txt"), "x").unwrap();

    let tool = LsDirTool;
    // depth=1：只显示第一层
    let result = tool
        .call(json!({ "path": "deep", "depth": 1 }), &ctx)
        .await;

    assert!(!result.is_error);
    assert!(result.content.starts_with("deep\n"), "应显示根路径：{}", result.content);
    assert!(result.content.contains("l1/"), "应显示第一层目录：{}", result.content);
    assert!(!result.content.contains("x.txt"), "depth=1 不应显示深层文件：{}", result.content);
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn ls_dir路径越界被拒绝() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = LsDirTool;
    let result = tool.call(json!({ "path": "../../etc" }), &ctx).await;

    assert!(result.is_error, "路径越界应为 is_error");
    assert!(result.content.contains("越界"));
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file大文件截断() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    // 写入 20KB 数据（超过 10KB 阈值）
    let big_content = "A".repeat(20_000);
    std::fs::write(ws.join("big.txt"), &big_content).unwrap();

    let tool = ReadFileTool;
    let result = tool.call(json!({"path": "big.txt"}), &ctx).await;

    assert!(!result.is_error);
    assert!(result.content.contains("截断"), "大文件应提示截断");
    cleanup_workspace(&ws);
}

// ════════════════════════════════════════════════════════════════
// WriteFileTool 测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn write_file写入文件成功() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = WriteFileTool;
    let result = tool
        .call(json!({"path": "output.json", "content": "hello"}), &ctx)
        .await;

    assert!(!result.is_error);
    assert!(result.content.contains("写入成功"));
    // 验证文件确实被写入
    let content = std::fs::read_to_string(ws.join("output.json")).unwrap();
    assert_eq!(content, "hello");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn write_file自动创建子目录() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = WriteFileTool;
    let result = tool
        .call(
            json!({"path": "sub/dir/data.json", "content": "{}"}),
            &ctx,
        )
        .await;

    assert!(!result.is_error);
    assert!(ws.join("sub/dir/data.json").exists());
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn write_file路径越界被拒绝() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = WriteFileTool;
    let result = tool
        .call(json!({"path": "../../escape.json", "content": "evil"}), &ctx)
        .await;

    assert!(result.is_error, "路径越界应为 is_error");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn write_file缺少content参数() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = WriteFileTool;
    let result = tool.call(json!({"path": "out.json"}), &ctx).await;

    assert!(result.is_error);
    assert!(result.content.contains("content"));
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn write_file拒绝不支持的文件类型() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = WriteFileTool;
    let result = tool
        .call(json!({"path": "output.txt", "content": "hello"}), &ctx)
        .await;

    assert!(result.is_error, "不支持的文件类型应报错");
    assert!(result.content.contains("文件类型不支持"));
    assert!(!ws.join("output.txt").exists(), "不应写入不支持的文件");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn write_file允许的文件类型全部放行() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    let tool = WriteFileTool;

    for ext in ["md", "json", "html", "ts", "tsx", "svg"] {
        let path = format!("out.{ext}");
        let result = tool.call(json!({"path": path, "content": "x"}), &ctx).await;
        assert!(!result.is_error, "{ext} 应被允许，实际：{}", result.content);
        assert!(ws.join(&path).exists(), "{ext} 文件应写入");
    }
    cleanup_workspace(&ws);
}

// ════════════════════════════════════════════════════════════════
// HttpRequestTool 测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn http_request空白名单拒绝所有域名() {
    let tool = HttpRequestTool::new();
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool
        .call(
            json!({"method": "GET", "url": "https://api.example.com/data"}),
            &ctx,
        )
        .await;

    assert!(result.is_error, "空白名单应拒绝所有请求");
    assert!(result.content.contains("白名单"));
}

#[tokio::test]
async fn http_request缺少url参数() {
    let tool = HttpRequestTool::new();
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool.call(json!({"method": "GET"}), &ctx).await;

    assert!(result.is_error);
    assert!(result.content.contains("url"));
}

#[tokio::test]
async fn http_request白名单域名通过校验() {
    // 用带白名单的实例测试（不实际发请求，只验证域名校验逻辑）
    let tool = HttpRequestTool::with_allowed_domains(vec!["api.example.com".into()]);
    let ctx = make_ctx(PathBuf::from("/tmp"));

    // 这个请求会通过域名校验但可能因网络问题失败
    // 我们只验证它不因为白名单问题报错
    let result = tool
        .call(
            json!({"method": "GET", "url": "https://api.example.com/data"}),
            &ctx,
        )
        .await;

    // 不检查 is_error（可能因无网络而失败），只检查不是白名单拒绝
    assert!(
        !result.content.contains("白名单"),
        "白名单内域名不应被白名单拒绝，实际：{}",
        result.content
    );
}

// ════════════════════════════════════════════════════════════════
// WebFetchTool 测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn web_fetch缺少url参数() {
    let tool = WebFetchTool::new();
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool.call(json!({}), &ctx).await;

    assert!(result.is_error);
    assert!(result.content.contains("url"));
}

// ════════════════════════════════════════════════════════════════
// MemoryReadTool 测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn memory_read纯内存模式返回空提示() {
    let tool = MemoryReadTool::new();
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool.call(json!({}), &ctx).await;

    assert!(!result.is_error);
    assert!(result.content.contains("纯内存模式"));
}

#[tokio::test]
async fn memory_read有key纯内存模式() {
    let tool = MemoryReadTool::new();
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool.call(json!({"key": "task_info"}), &ctx).await;

    assert!(!result.is_error);
    assert!(result.content.contains("纯内存模式"));
}

// ════════════════════════════════════════════════════════════════
// MemoryWriteTool 测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn memory_write纯内存模式跳过写入() {
    let tool = MemoryWriteTool::new();
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool
        .call(json!({"key": "k1", "value": "v1"}), &ctx)
        .await;

    assert!(!result.is_error, "纯内存模式不应报错");
    assert!(result.content.contains("未持久化"));
}

#[tokio::test]
async fn memory_write缺少key参数() {
    let tool = MemoryWriteTool::new();
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool.call(json!({"value": "v"}), &ctx).await;

    assert!(result.is_error);
    assert!(result.content.contains("key"));
}

#[tokio::test]
async fn memory_write缺少value参数() {
    let tool = MemoryWriteTool::new();
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool.call(json!({"key": "k"}), &ctx).await;

    assert!(result.is_error);
    assert!(result.content.contains("value"));
}

// ════════════════════════════════════════════════════════════════
// FinishTool 测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn finish_tool标记为终止工具() {
    let tool = FinishTool;
    assert!(tool.is_terminal(), "FinishTool 应为终止工具");
}

#[tokio::test]
async fn finish_tool返回summary() {
    let tool = FinishTool;
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool
        .call(json!({"summary": "任务已完成"}), &ctx)
        .await;

    assert!(!result.is_error);
    assert_eq!(result.content, "任务已完成");
}

#[tokio::test]
async fn finish_tool无summary返回空字符串() {
    let tool = FinishTool;
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool.call(json!({}), &ctx).await;

    assert!(!result.is_error);
    assert_eq!(result.content, "");
}

// ════════════════════════════════════════════════════════════════
// AskUserTool 测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn ask_user_tool标记为挂起工具() {
    let tool = AskUserTool;
    // 演进重构步骤 4：ask_user 从终止工具改为挂起工具（HITL）
    assert!(!tool.is_terminal(), "AskUserTool 应为挂起工具（非终止）");
}

#[tokio::test]
async fn ask_user_tool返回question() {
    let tool = AskUserTool;
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool
        .call(json!({"question": "请提供用户名"}), &ctx)
        .await;

    assert!(!result.is_error);
    assert_eq!(result.content, "请提供用户名");
    // 挂起信号：suspended == true（不注入 tool_result，run 进入 Waiting）
    assert!(result.suspended, "AskUserTool 应返回挂起信号");
}

#[tokio::test]
async fn ask_user_tool缺少question() {
    let tool = AskUserTool;
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool.call(json!({}), &ctx).await;

    assert!(result.is_error);
    assert!(result.content.contains("question"));
}

#[tokio::test]
async fn ask_user_tool默认text类型只传question() {
    let tool = AskUserTool;
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool
        .call(json!({"question": "请输入用户名"}), &ctx)
        .await;

    assert!(!result.is_error, "默认 text 应通过");
    assert!(result.suspended);
    assert_eq!(result.content, "请输入用户名");
}

#[tokio::test]
async fn ask_user_tool单选题带options() {
    let tool = AskUserTool;
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool
        .call(
            json!({
                "question": "选择部署环境",
                "type": "single_select",
                "options": ["dev", "staging", "prod"]
            }),
            &ctx,
        )
        .await;

    assert!(!result.is_error, "单选题应通过");
    assert!(result.suspended);
    assert_eq!(result.content, "选择部署环境");
}

#[tokio::test]
async fn ask_user_tool多选题带options() {
    let tool = AskUserTool;
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool
        .call(
            json!({
                "question": "选择需要的模块",
                "type": "multi_select",
                "options": ["auth", "payment", "notification"]
            }),
            &ctx,
        )
        .await;

    assert!(!result.is_error, "多选题应通过");
    assert!(result.suspended);
}

#[tokio::test]
async fn ask_user_tool选择题缺少options报错() {
    let tool = AskUserTool;
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool
        .call(json!({"question": "选一个", "type": "single_select"}), &ctx)
        .await;

    assert!(result.is_error);
    assert!(result.content.contains("options"));
}

#[tokio::test]
async fn ask_user_tool选择题options为空报错() {
    let tool = AskUserTool;
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool
        .call(
            json!({"question": "选几个", "type": "multi_select", "options": []}),
            &ctx,
        )
        .await;

    assert!(result.is_error);
    assert!(result.content.contains("options"));
}

#[tokio::test]
async fn ask_user_tool非法type报错() {
    let tool = AskUserTool;
    let ctx = make_ctx(PathBuf::from("/tmp"));

    let result = tool
        .call(json!({"question": "?", "type": "boolean"}), &ctx)
        .await;

    assert!(result.is_error);
    assert!(result.content.contains("type"));
}

// ════════════════════════════════════════════════════════════════
// EditFileTool 测试（ADR-034 决策 3：精准编辑）
// ════════════════════════════════════════════════════════════════

#[test]
fn edit_file查找替换仅替换首个() {
    assert_eq!(
        EditFileTool::apply_replace("a=1\na=2\n".into(), "a", "b", false),
        Some("b=1\na=2\n".into())
    );
}

#[test]
fn edit_file查找替换全替换() {
    assert_eq!(
        EditFileTool::apply_replace("a=1\na=2\n".into(), "a", "b", true),
        Some("b=1\nb=2\n".into())
    );
}

#[test]
fn edit_file查找替换未命中或空old返回None() {
    assert_eq!(EditFileTool::apply_replace("abc".into(), "", "x", true), None);
    assert_eq!(EditFileTool::apply_replace("abc".into(), "zzz", "x", true), None);
}

#[test]
fn edit_file行区间替换中部() {
    let out = EditFileTool::apply_line_range("l1\nl2\nl3\n", 2, 2, "X").unwrap();
    assert_eq!(out, "l1\nX\nl3\n");
}

#[test]
fn edit_file行区间空串删行() {
    let out = EditFileTool::apply_line_range("l1\nl2\nl3\n", 2, 3, "").unwrap();
    assert_eq!(out, "l1\n");
}

#[test]
fn edit_file行区间多行替换() {
    let out = EditFileTool::apply_line_range("l1\nl2\nl3\n", 2, 3, "a\nb").unwrap();
    assert_eq!(out, "l1\na\nb\n");
}

#[test]
fn edit_file行区间无结尾换行保持() {
    // 原文件不以换行结尾，替换后同样不补结尾换行
    let out = EditFileTool::apply_line_range("l1\nl2\nl3", 1, 1, "X").unwrap();
    assert_eq!(out, "X\nl2\nl3");
}

#[test]
fn edit_file行区间非法范围报错() {
    assert!(EditFileTool::apply_line_range("l1\nl2\n", 0, 1, "X").is_err());
    assert!(EditFileTool::apply_line_range("l1\nl2\n", 2, 1, "X").is_err());
    assert!(EditFileTool::apply_line_range("l1\nl2\n", 1, 9, "X").is_err());
}

// ─── EditFileTool 产物标记（ADR-034 决策 4：以 trait 标记而非工具名比较）───

#[test]
fn edit_file声明产物产出() {
    let tool = EditFileTool;
    assert!(!tool.is_terminal());
    assert!(tool.produces_artifact(), "edit_file 首次写入/覆盖登记都应触发产物登记");
}

// ════════════════════════════════════════════════════════════════
// 普通工具 is_terminal 默认值测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn 普通工具is_terminal默认false() {
    let read_tool = ReadFileTool;
    let write_tool = WriteFileTool;
    let http_tool = HttpRequestTool::new();
    let fetch_tool = WebFetchTool::new();
    let search_tool = WebSearchTool::new(None);
    let mem_read = MemoryReadTool::new();
    let mem_write = MemoryWriteTool::new();

    assert!(!read_tool.is_terminal());
    assert!(!write_tool.is_terminal());
    assert!(!http_tool.is_terminal());
    assert!(!fetch_tool.is_terminal());
    assert!(!search_tool.is_terminal());
    assert!(search_tool.read_only(), "web_search 应为只读工具");
    assert!(!mem_read.is_terminal());
    assert!(!mem_write.is_terminal());
}

// ════════════════════════════════════════════════════════════════
// register_builtin_tools 测试
// ════════════════════════════════════════════════════════════════

#[test]
fn register_builtin_tools注册内置工具() {
    let mut registry = ToolRegistry::new();
    register_builtin_tools(&mut registry, std::path::Path::new("deno"), None, None);

    assert_eq!(registry.len(), 13, "应注册 13 个内置工具");

    let names = registry.names();
    assert!(names.contains(&"ls_dir".to_string()), "应注册 ls_dir");
    for expected in [
        "run_script",
        "read_file",
        "write_file",
        "edit_file",
        "ls_dir",
        "http_request",
        "web_structure",
        "web_fetch",
        "web_search",
        "memory_read",
        "memory_write",
        "finish",
        "ask_user",
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "缺少工具：{expected}"
        );
    }
}

// ════════════════════════════════════════════════════════════════
// truncate_text 测试
// ════════════════════════════════════════════════════════════════

#[test]
fn truncate_text短文本不截断() {
    let result = truncate_text("hello", 100);
    assert_eq!(result, "hello");
}

#[test]
fn truncate_text超长文本截断() {
    let input = "A".repeat(100);
    let result = truncate_text(&input, 50);
    assert!(result.contains("截断"), "应提示截断");
    assert!(result.len() < input.len() + 50); // 截断后远短于原文
}

#[test]
fn truncate_text_utf8字符边界安全() {
    let input = "你好世界".repeat(100); // 每个汉字 3 字节
    let result = truncate_text(&input, 10); // 在字符中间截断
    // 不应 panic（UTF-8 边界安全）
    assert!(result.contains("截断"));
}
