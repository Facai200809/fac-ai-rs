//! REPL 流式事件渲染测试（cli/repl.rs 的 render_stream_event）
//!
//! 纯函数测试：各类流式事件 → 终端渲染文本的正确性
//! （文本拼接 / 思考前缀 / 工具前缀 / 错误标记 / 静默事件）。

use serde_json::json;

use crate::cli::repl::render_stream_event;
use crate::shared::schema::stream::AgentStreamEvent;

// ── 文本生命周期 ────────────────────────────────────────

#[test]
fn 文本增量_直接拼接内容() {
    let out = render_stream_event(&AgentStreamEvent::TextDelta {
        message_id: "m1".into(),
        delta: "你好".into(),
    });
    assert_eq!(out, "你好");
}

#[test]
fn 文本结束_换行() {
    let out = render_stream_event(&AgentStreamEvent::TextEnd {
        message_id: "m1".into(),
        whole: None,
    });
    assert_eq!(out, "\n");
}

#[test]
fn 文本开始_静默() {
    let out = render_stream_event(&AgentStreamEvent::TextStart {
        message_id: "m1".into(),
        meta: None,
    });
    assert!(out.is_empty(), "TextStart 不应输出任何内容");
}

// ── 思考生命周期 ────────────────────────────────────────

#[test]
fn 思考开始_带灰色前缀() {
    let out = render_stream_event(&AgentStreamEvent::ReasonStart {
        message_id: "r1".into(),
    });
    assert!(out.contains("[思考]"), "思考开始应带 [思考] 前缀: {out}");
    assert!(out.contains("\x1b[90m"), "思考应使用灰色 ANSI: {out}");
}

#[test]
fn 思考增量_灰色着色() {
    let out = render_stream_event(&AgentStreamEvent::ReasonDelta {
        message_id: "r1".into(),
        delta: "正在分析".into(),
    });
    assert!(out.contains("正在分析"), "思考增量应包含内容: {out}");
    assert!(out.contains("\x1b[90m"), "思考增量应使用灰色 ANSI: {out}");
    assert!(out.contains("\x1b[0m"), "思考增量应重置颜色: {out}");
}

#[test]
fn 思考结束_换行并重置颜色() {
    let out = render_stream_event(&AgentStreamEvent::ReasonEnd {
        message_id: "r1".into(),
    });
    assert!(out.contains("\x1b[0m"), "思考结束应重置颜色: {out}");
    assert!(out.ends_with('\n'), "思考结束应换行: {out}");
}

// ── 工具生命周期 ────────────────────────────────────────

#[test]
fn 工具开始_带工具名前缀() {
    let out = render_stream_event(&AgentStreamEvent::ToolStart {
        message_id: "call_1".into(),
        tool_name: "web_search".into(),
    });
    assert!(out.contains("[工具] web_search"), "工具开始应带名称: {out}");
    assert!(out.contains("\x1b[36m"), "工具应使用青色 ANSI: {out}");
}

#[test]
fn 工具增量_青色着色() {
    let out = render_stream_event(&AgentStreamEvent::ToolDelta {
        message_id: "call_1".into(),
        delta: "{\"q\":".into(),
    });
    assert!(out.contains("{\"q\":"), "工具增量应包含参数片段: {out}");
    assert!(out.contains("\x1b[36m"), "工具增量应使用青色 ANSI: {out}");
}

#[test]
fn 工具结束_换行() {
    let out = render_stream_event(&AgentStreamEvent::ToolEnd {
        message_id: "call_1".into(),
    });
    assert_eq!(out, "\n");
}

// ── 流级事件 ────────────────────────────────────────────

#[test]
fn 流开始_静默() {
    let out = render_stream_event(&AgentStreamEvent::StreamStart);
    assert!(out.is_empty(), "StreamStart 不应输出任何内容");
}

#[test]
fn 流结束_静默() {
    // 最终结果由 chat 返回后统一展示，流结束不再输出，避免重复换行
    let out = render_stream_event(&AgentStreamEvent::StreamEnd {
        stop_reason: "end_turn".into(),
    });
    assert!(out.is_empty(), "StreamEnd 不应输出任何内容");
}

#[test]
fn 流错误_红色标记() {
    let out = render_stream_event(&AgentStreamEvent::StreamError {
        error: "连接中断".into(),
    });
    assert!(out.contains("[流错误] 连接中断"), "流错误应带标记: {out}");
    assert!(out.contains("\x1b[31m"), "流错误应使用红色 ANSI: {out}");
}

// ── 组合渲染（模拟一次完整文本输出流） ──────────────────

#[test]
fn 组合渲染_文本流拼接为完整文本() {
    let events = [
        AgentStreamEvent::StreamStart,
        AgentStreamEvent::TextStart {
            message_id: "m1".into(),
            meta: None,
        },
        AgentStreamEvent::TextDelta {
            message_id: "m1".into(),
            delta: "你好，".into(),
        },
        AgentStreamEvent::TextDelta {
            message_id: "m1".into(),
            delta: "世界".into(),
        },
        AgentStreamEvent::TextEnd {
            message_id: "m1".into(),
            whole: Some("你好，世界".into()),
        },
        AgentStreamEvent::StreamEnd {
            stop_reason: "end_turn".into(),
        },
    ];
    let rendered: String = events.iter().map(render_stream_event).collect();
    assert_eq!(rendered, "你好，世界\n", "组合渲染应拼接 delta 并换行: {rendered:?}");
}

#[test]
fn 组合渲染_工具调用流_带名称与参数() {
    let events = [
        AgentStreamEvent::ToolStart {
            message_id: "call_1".into(),
            tool_name: "ask_user".into(),
        },
        AgentStreamEvent::ToolDelta {
            message_id: "call_1".into(),
            delta: json!({"question": "请确认"}).to_string(),
        },
        AgentStreamEvent::ToolEnd {
            message_id: "call_1".into(),
        },
    ];
    let rendered: String = events.iter().map(render_stream_event).collect();
    assert!(rendered.contains("[工具] ask_user"), "组合应含工具名: {rendered:?}");
    assert!(rendered.contains("question"), "组合应含参数 JSON: {rendered:?}");
}
