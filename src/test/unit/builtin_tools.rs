//! 内置工具集单元测试（步骤 8）
//!
//! 测试覆盖：
//! - ReadFileTool / WriteFileTool：文件读写、路径越界、行分页与续读回执、文件类型限制
//! - DeleteFileTool：删除/递归/根目录与 .agents 保护（ADR-060）
//! - HttpRequestTool：域名白名单拒绝、参数校验
//! - WebFetchTool：url 参数校验
//! - MemoryReadTool / MemoryWriteTool：纯内存模式降级
//! - FinishTool / AskUserTool：is_terminal、参数校验
//! - register_builtin_tools：注册数量
//! - truncate_text：截断逻辑

use crate::agent::tool::builtin::control::{AskUserTool, FinishTool};
use crate::agent::tool::builtin::data::{
    DeleteFileTool, EditFileTool, LsDirTool, ReadFileTool, WriteFileTool,
};
use crate::agent::tool::builtin::http::HttpRequestTool;
use crate::agent::tool::builtin::memory::{MemoryReadTool, MemoryWriteTool};
use crate::agent::tool::builtin::web::{WebFetchTool, WebSearchTool};
use crate::agent::tool::builtin::truncate_text;
use crate::agent::tool::builtin::{
    register_builtin_tools, spill_truncate, TOOL_OUTPUT_SPILL_BYTES, TOOL_RESULT_CACHE_DIR,
};
use crate::agent::tool::{Tool, ToolContext, ToolRegistry};
use crate::shared::policy::artifact::ALLOWED_ARTIFACT_EXTENSIONS;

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

    let tool = ReadFileTool::new(51200);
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

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "missing.txt"}), &ctx).await;

    assert!(result.is_error, "文件不存在应为 is_error");
    assert!(result.content.contains("读取失败"));
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file路径越界被拒绝() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "../../../etc/passwd"}), &ctx).await;

    assert!(result.is_error, "路径越界应为 is_error");
    assert!(result.content.contains("越界"));
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file绝对路径被拒绝() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "/etc/passwd"}), &ctx).await;

    assert!(result.is_error, "绝对路径应为 is_error");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file缺少path参数() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let tool = ReadFileTool::new(51200);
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

    let tool = ReadFileTool::new(51200);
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
async fn read_file不再按10KB硬截断() {
    // ADR-054：取消 10KB 硬截断，20KB 内容在行分页（默认 2000 行）范围内应完整返回
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    let big_content = "A".repeat(20_000);
    std::fs::write(ws.join("big.txt"), &big_content).unwrap();

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "big.txt"}), &ctx).await;

    assert!(!result.is_error);
    assert_eq!(result.content, big_content, "20KB 内容应完整返回，不再被 10KB 阈值截断");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file中文长文不再被10KB阈值折半() {
    // 中文 UTF-8 为 3 字节/字符：12000 字节超过旧 10KB 阈值，旧逻辑只能返回约 3400 字
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    let content = "中".repeat(4000);
    std::fs::write(ws.join("cn.md"), &content).unwrap();

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "cn.md"}), &ctx).await;

    assert!(!result.is_error);
    assert_eq!(result.content.chars().count(), 4000, "12000 字节中文应完整返回");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file按行分页并给出续读回执() {
    // 3000 行文件：默认上限 2000 行 → 返回 1–2000 行 + 可续读回执
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    let content = (1..=3000)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(ws.join("many.txt"), &content).unwrap();

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "many.txt"}), &ctx).await;

    assert!(!result.is_error);
    assert!(result.content.starts_with("line1\n"), "应从第 1 行开始");
    assert!(result.content.contains("line2000"), "应含第 2000 行");
    assert!(
        result.content.contains("已返回第 1–2000 行，共 3000 行"),
        "回执应给出已返回行区间与总行数：{}",
        result.content
    );
    assert!(
        result.content.contains("offset=2001"),
        "回执应给出下次续读的 offset：{}",
        result.content
    );
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file按offset续读至末尾无回执() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    let content = (1..=3000)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(ws.join("many.txt"), &content).unwrap();

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "many.txt", "offset": 2001}), &ctx).await;

    assert!(!result.is_error);
    assert!(result.content.starts_with("line2001\n"), "应从第 2001 行开始：{}", result.content);
    assert!(result.content.ends_with("line3000"), "应读到末行");
    assert!(!result.content.contains("已返回第"), "读完不应再给续读回执");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file显式limit按行截断() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    let content = (1..=100)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(ws.join("t.txt"), &content).unwrap();

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "t.txt", "limit": 10}), &ctx).await;

    assert!(!result.is_error);
    assert!(result.content.contains("已返回第 1–10 行，共 100 行"), "{}", result.content);
    assert!(result.content.contains("offset=11"), "{}", result.content);
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file字节安全阀截断给出续读回执() {
    // 安全阀设为 40 字节：仅返回能容纳的前几行，并给出行区间与续读参数
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    let content = (1..=50)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(ws.join("small.txt"), &content).unwrap();

    let tool = ReadFileTool::new(40);
    let result = tool.call(json!({"path": "small.txt"}), &ctx).await;

    assert!(!result.is_error);
    assert!(result.content.starts_with("line1\n"), "{}", result.content);
    assert!(result.content.contains("已返回第 1–"), "{}", result.content);
    assert!(result.content.contains("共 50 行"), "{}", result.content);
    assert!(result.content.contains("offset="), "应给出续读参数：{}", result.content);
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file单行超长时至少返回该行() {
    // 单行自身超过安全阀：仍返回该行（超长内容交外层截断器兜底），避免模型读不到任何内容而空转
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::write(ws.join("one.txt"), "X".repeat(500)).unwrap();

    let tool = ReadFileTool::new(10);
    let result = tool.call(json!({"path": "one.txt"}), &ctx).await;

    assert!(!result.is_error);
    assert_eq!(result.content, "X".repeat(500), "单行超长时应返回该行本体");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file_offset越界给出提示() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::write(ws.join("t.txt"), "l1\nl2\nl3\n").unwrap();

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "t.txt", "offset": 99}), &ctx).await;

    assert!(!result.is_error, "越界应为提示而非错误");
    assert!(result.content.contains("共 3 行"), "应提示总行数：{}", result.content);
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file完整读取不含续读回执() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::write(ws.join("small.md"), "# 标题\n\n正文\n").unwrap();

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "small.md"}), &ctx).await;

    assert!(!result.is_error);
    assert_eq!(
        result.content, "# 标题\n\n正文\n",
        "完整读取应原样返回（含结尾换行），且不追加回执"
    );
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn read_file线上样本规格50KB文档一次读完() {
    // 回归：复现线上会话 7505898707594907675 的样本规格（963 行 / 约 50KB 中文文档）。
    // 修复前只返回前 10240 字节（20%），模型被迫用 11 个 turn 自建脚本分页；
    // 修复后默认行上限 2000、字节安全阀 51200 → 应一次完整返回。
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    let content = (1..=963)
        .map(|i| {
            let mut line = format!("第{i}行");
            while line.len() < 47 {
                line.push('中');
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    assert!(
        content.len() > 10_240 && content.len() < 51_200,
        "样本应落在「旧 10KB 阈值」与「新安全阀」之间，实际 {} 字节",
        content.len()
    );
    std::fs::write(ws.join("样本.md"), &content).unwrap();

    let tool = ReadFileTool::new(51200);
    let result = tool.call(json!({"path": "样本.md"}), &ctx).await;

    assert!(!result.is_error);
    assert_eq!(result.content, content, "约 50KB / 963 行的文档应一次完整返回");
    assert!(
        !result.content.contains("已返回第"),
        "一次读完不应出现续读回执"
    );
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

    // 直接遍历白名单常量：清单增删即测试同步，避免第三份硬编码清单漂移（ADR-043）
    for &ext in ALLOWED_ARTIFACT_EXTENSIONS.iter() {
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

// ════════════════════════════════════════════════════════════════
// 普通工具 is_terminal 默认值测试
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn 普通工具is_terminal默认false() {
    let read_tool = ReadFileTool::new(51200);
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
// DeleteFileTool 测试（ADR-060）
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn delete_file删除文件成功() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::write(ws.join("tmp.json"), "{}").unwrap();

    let result = DeleteFileTool
        .call(json!({"path": "tmp.json"}), &ctx)
        .await;

    assert!(!result.is_error, "删除已有文件应成功：{}", result.content);
    assert!(result.content.contains("已删除文件"));
    assert!(!ws.join("tmp.json").exists(), "文件应已被删除");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn delete_file目标不存在返回错误() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let result = DeleteFileTool
        .call(json!({"path": "missing.json"}), &ctx)
        .await;

    assert!(result.is_error, "目标不存在应为 is_error");
    assert!(result.content.contains("不存在"));
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn delete_file路径越界被拒绝() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    let result = DeleteFileTool
        .call(json!({"path": "../../../etc/passwd"}), &ctx)
        .await;

    assert!(result.is_error, "路径越界应为 is_error");
    assert!(result.content.contains("越界"));
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn delete_file目录需显式recursive() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::create_dir_all(ws.join("out/nested")).unwrap();
    std::fs::write(ws.join("out/nested/a.txt"), "x").unwrap();

    let result = DeleteFileTool.call(json!({"path": "out"}), &ctx).await;

    assert!(result.is_error, "未传 recursive 删目录应为 is_error");
    assert!(result.content.contains("recursive=true"));
    assert!(ws.join("out/nested/a.txt").exists(), "拒绝时不得删除任何内容");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn delete_file递归删除目录() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::create_dir_all(ws.join("out/nested")).unwrap();
    std::fs::write(ws.join("out/nested/a.txt"), "x").unwrap();

    let result = DeleteFileTool
        .call(json!({"path": "out", "recursive": true}), &ctx)
        .await;

    assert!(!result.is_error, "递归删目录应成功：{}", result.content);
    assert!(result.content.contains("已删除目录"));
    assert!(!ws.join("out").exists(), "目录应已被删除");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn delete_file拒绝删除workspace根() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());

    for path in [".", ""] {
        let result = DeleteFileTool
            .call(json!({"path": path, "recursive": true}), &ctx)
            .await;
        assert!(result.is_error, "删 workspace 根（path={path:?}）应被拒绝");
        assert!(result.content.contains("根目录"));
    }
    assert!(ws.exists(), "workspace 必须仍在");
    cleanup_workspace(&ws);
}

#[tokio::test]
async fn delete_file拒绝删除dot_agents内部路径() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    std::fs::create_dir_all(ws.join(".agents/tool-result-cache")).unwrap();
    std::fs::write(ws.join(".agents/tool-result-cache/x.txt"), "x").unwrap();

    for path in [".agents", ".agents/tool-result-cache/x.txt"] {
        let result = DeleteFileTool
            .call(json!({"path": path, "recursive": true}), &ctx)
            .await;
        assert!(result.is_error, ".agents 内部路径（{path}）应被拒绝");
        assert!(result.content.contains(".agents"));
    }
    assert!(ws.join(".agents/tool-result-cache/x.txt").exists(), "运行期状态必须保留");
    cleanup_workspace(&ws);
}

#[cfg(unix)]
#[tokio::test]
async fn delete_file符号链接只删链接不删目标() {
    let ws = make_temp_workspace();
    let ctx = make_ctx(ws.clone());
    let target = ws.join("real.txt");
    std::fs::write(&target, "keep").unwrap();
    std::os::unix::fs::symlink(&target, ws.join("link.txt")).unwrap();

    let result = DeleteFileTool
        .call(json!({"path": "link.txt"}), &ctx)
        .await;

    assert!(!result.is_error, "删符号链接应成功：{}", result.content);
    assert!(result.content.contains("符号链接"));
    assert!(
        !ws.join("link.txt").symlink_metadata().is_ok(),
        "链接本身应已删除"
    );
    assert!(target.exists(), "链接目标不得被删除");
    cleanup_workspace(&ws);
}

#[test]
fn delete_file为串行工具且非终止() {
    assert!(!DeleteFileTool.read_only(), "delete_file 应为串行（有状态）工具");
    assert!(!DeleteFileTool.is_terminal());
}

// ════════════════════════════════════════════════════════════════
// register_builtin_tools 测试
// ════════════════════════════════════════════════════════════════

#[test]
fn register_builtin_tools注册内置工具() {
    let mut registry = ToolRegistry::new();
    register_builtin_tools(
        &mut registry,
        std::path::Path::new("deno"),
        std::path::Path::new("python"),
        None,
        None,
        51_200,
    );

    assert_eq!(registry.len(), 15, "应注册 15 个内置工具");

    let names = registry.names();
    assert!(names.contains(&"ls_dir".to_string()), "应注册 ls_dir");
    for expected in [
        "run_script_by_deno",
        "run_python_script",
        "read_file",
        "write_file",
        "edit_file",
        "ls_dir",
        "delete_file",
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

// ════════════════════════════════════════════════════════════════
// spill_truncate 测试（ADR-055：脚本类工具输出落盘自治）
// ════════════════════════════════════════════════════════════════

#[test]
fn spill_truncate未超限原样返回且不落盘() {
    let ws = make_temp_workspace();
    let out = spill_truncate("run_script_by_deno", "短输出", &ws, TOOL_OUTPUT_SPILL_BYTES);

    assert_eq!(out.text, "短输出");
    assert!(!out.was_truncated, "未超限不应标记截断");
    assert!(out.relative_path.is_none());
    assert!(
        !ws.join(TOOL_RESULT_CACHE_DIR).exists(),
        "未超限不应创建落盘目录"
    );
    cleanup_workspace(&ws);
}

#[test]
fn spill_truncate超限落盘全量且返回首尾各半() {
    let ws = make_temp_workspace();
    // 构造 ~120KB 输出，首尾用可辨识标记
    let content = format!("HEAD_MARK_{}_TAIL_MARK", "x".repeat(120_000));
    let out = spill_truncate("run_script_by_deno", &content, &ws, TOOL_OUTPUT_SPILL_BYTES);

    assert!(out.was_truncated, "超限应标记截断");
    assert!(out.text.len() < content.len(), "返回内容应短于全量");

    // 落盘文件存在且内容为全量（这是本决策的核心：截断不等于丢弃）
    let full = out.full_path.as_ref().expect("超限必须落盘");
    let saved = std::fs::read_to_string(full).expect("落盘文件应可读");
    assert_eq!(saved.len(), content.len(), "落盘内容必须是全量");

    // 首尾各半：头部与尾部标记都应保留
    assert!(out.text.starts_with("HEAD_MARK_"), "应保留头部");
    assert!(out.text.ends_with("_TAIL_MARK"), "应保留尾部");

    let rel = out.relative_path.expect("应给出相对路径");
    assert!(
        rel.starts_with(TOOL_RESULT_CACHE_DIR),
        "相对路径应位于 {TOOL_RESULT_CACHE_DIR}，实际：{}",
        rel.display()
    );
    assert!(
        full.starts_with(&ws),
        "落盘文件必须位于会话 workspace 内"
    );
    cleanup_workspace(&ws);
}

#[test]
fn spill_truncate返回文本包含read_file续读指引() {
    let ws = make_temp_workspace();
    let out = spill_truncate("run_python_script", &"y".repeat(60_000), &ws, TOOL_OUTPUT_SPILL_BYTES);

    assert!(out.text.contains("read_file"), "指引必须点名 read_file 工具");
    assert!(out.text.contains("offset"), "指引必须点明 offset 参数");
    assert!(out.text.contains("limit"), "指引必须点明 limit 参数");
    assert!(
        out.text.contains(TOOL_RESULT_CACHE_DIR),
        "指引必须包含落盘文件的相对路径"
    );
    assert!(
        out.text.contains("run_python_script_"),
        "文件名应带工具名前缀，便于识别来源"
    );
    cleanup_workspace(&ws);
}

#[test]
fn spill_truncate返回总长小于外层默认阈值() {
    // 内层阈值 + 指引必须 < 外层 agent.tool-output-max-bytes 默认值（51200），
    // 否则内层已落盘的输出会被 OutputTruncator 二次截断并重复落盘（ADR-055 决策 6）
    let ws = make_temp_workspace();
    let out = spill_truncate(
        "run_script_by_deno",
        &"z".repeat(10_000_000),
        &ws,
        TOOL_OUTPUT_SPILL_BYTES,
    );

    assert!(
        out.text.len() < 51_200,
        "截断后返回 {} 字节，超出外层默认阈值 51200",
        out.text.len()
    );
    cleanup_workspace(&ws);
}

#[test]
fn spill_truncate零阈值不截断() {
    let ws = make_temp_workspace();
    let out = spill_truncate("run_script_by_deno", &"a".repeat(200_000), &ws, 0);

    assert!(!out.was_truncated, "0 表示不截断");
    assert_eq!(out.text.len(), 200_000);
    cleanup_workspace(&ws);
}

#[test]
fn spill_truncate_多字节截断边界安全() {
    let ws = make_temp_workspace();
    // 中文每字 3 字节，阈值取奇数使其落在字符中间
    let content = "中文脚本输出".repeat(2_000);
    let out = spill_truncate("web_structure", &content, &ws, 5_001);

    assert!(out.was_truncated);
    assert!(out.text.contains("截断"));
    cleanup_workspace(&ws);
}

#[test]
fn spill_truncate落盘失败降级不抛错() {
    // workspace 指向一个已存在的普通文件 → create_dir_all 必然失败
    let dir = make_temp_workspace();
    let blocker = dir.join("blocker.txt");
    std::fs::write(&blocker, "x").expect("写占位文件失败");

    let out = spill_truncate("run_script_by_deno", &"b".repeat(64_000), &blocker, TOOL_OUTPUT_SPILL_BYTES);

    assert!(out.was_truncated, "落盘失败仍是截断状态");
    assert!(out.relative_path.is_none(), "落盘失败不应给出续读路径");
    assert!(out.text.contains("落盘失败"), "应提示已丢弃原因");
    cleanup_workspace(&dir);
}

#[test]
fn spill_truncate线上16KB脚本输出不再截断() {
    // 回归：线上会话 7505898707594907675 中 12–16KB 的脚本切片输出曾被 10KB 阈值硬砍
    let ws = make_temp_workspace();
    let content = "line of script output\n".repeat(700); // 约 16KB
    assert!(content.len() > 10_240 && content.len() < TOOL_OUTPUT_SPILL_BYTES);

    let out = spill_truncate("run_script_by_deno", &content, &ws, TOOL_OUTPUT_SPILL_BYTES);

    assert!(!out.was_truncated, "16KB 输出应完整返回");
    assert_eq!(out.text.len(), content.len());
    cleanup_workspace(&ws);
}
