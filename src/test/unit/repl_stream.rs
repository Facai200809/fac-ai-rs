//! REPL 流式事件渲染测试（cli/repl.rs 的 render_stream_event）
//!
//! 纯函数测试：各类 AG-UI 事件 → 终端渲染文本的正确性
//! （文本拼接 / 思考前缀 / 工具前缀 / 错误标记 / 静默事件）。

use serde_json::json;

use crate::cli::repl::render_stream_event;
use crate::shared::schema::agui::{AguiEnvelope, AguiEvent, AguiOutcome};

// ── 文本生命周期 ────────────────────────────────────────

#[test]
fn 文本增量_直接拼接内容() {
    let out = render_stream_event(&AguiEvent::TextMessageContent {
        message_id: "m1".into(),
        delta: "你好".into(),
    });
    assert_eq!(out, "你好");
}

#[test]
fn 文本结束_换行() {
    let out = render_stream_event(&AguiEvent::TextMessageEnd {
        message_id: "m1".into(),
    });
    assert_eq!(out, "\n");
}

#[test]
fn 文本开始_静默() {
    let out = render_stream_event(&AguiEvent::TextMessageStart {
        message_id: "m1".into(),
        role: "assistant".into(),
    });
    assert!(out.is_empty(), "TEXT_MESSAGE_START 不应输出任何内容");
}

// ── 思考生命周期 ────────────────────────────────────────

#[test]
fn 思考开始_带灰色前缀() {
    let out = render_stream_event(&AguiEvent::ReasoningMessageStart {
        message_id: "r1".into(),
        role: "reasoning".into(),
    });
    assert!(out.contains("[思考]"), "思考开始应带 [思考] 前缀: {out}");
    assert!(out.contains("\x1b[90m"), "思考应使用灰色 ANSI: {out}");
}

#[test]
fn 思考增量_灰色着色() {
    let out = render_stream_event(&AguiEvent::ReasoningMessageContent {
        message_id: "r1".into(),
        delta: "正在分析".into(),
    });
    assert!(out.contains("正在分析"), "思考增量应包含内容: {out}");
    assert!(out.contains("\x1b[90m"), "思考增量应使用灰色 ANSI: {out}");
    assert!(out.contains("\x1b[0m"), "思考增量应重置颜色: {out}");
}

#[test]
fn 思考结束_换行并重置颜色() {
    let out = render_stream_event(&AguiEvent::ReasoningMessageEnd {
        message_id: "r1".into(),
    });
    assert!(out.contains("\x1b[0m"), "思考结束应重置颜色: {out}");
    assert!(out.ends_with('\n'), "思考结束应换行: {out}");
}

// ── 工具生命周期 ────────────────────────────────────────

#[test]
fn 工具开始_带工具名前缀() {
    let out = render_stream_event(&AguiEvent::ToolCallStart {
        tool_call_id: "call_1".into(),
        tool_call_name: "web_search".into(),
    });
    assert!(out.contains("[工具] web_search"), "工具开始应带名称: {out}");
    assert!(out.contains("\x1b[36m"), "工具应使用青色 ANSI: {out}");
}

#[test]
fn 工具增量_青色着色() {
    let out = render_stream_event(&AguiEvent::ToolCallArgs {
        tool_call_id: "call_1".into(),
        delta: "{\"q\":".into(),
    });
    assert!(out.contains("{\"q\":"), "工具增量应包含参数片段: {out}");
    assert!(out.contains("\x1b[36m"), "工具增量应使用青色 ANSI: {out}");
}

#[test]
fn 工具结束_换行() {
    let out = render_stream_event(&AguiEvent::ToolCallEnd {
        tool_call_id: "call_1".into(),
    });
    assert_eq!(out, "\n");
}

// ── 流级事件 ────────────────────────────────────────────

#[test]
fn 运行开始_静默() {
    let out = render_stream_event(&AguiEvent::RunStarted {
        thread_id: "42".into(),
        run_id: "run_1".into(),
        parent_run_id: None,
    });
    assert!(out.is_empty(), "RUN_STARTED 不应输出任何内容");
}

#[test]
fn 运行结束_静默() {
    // 最终结果由 chat 返回后统一展示，流结束不再输出，避免重复换行
    let out = render_stream_event(&AguiEvent::RunFinished {
        thread_id: "42".into(),
        run_id: "run_1".into(),
        outcome: AguiOutcome::Success,
        stop_reason: Some("end_turn".into()),
    });
    assert!(out.is_empty(), "RUN_FINISHED 不应输出任何内容");
}

#[test]
fn 运行错误_红色标记() {
    let out = render_stream_event(&AguiEvent::RunError {
        message: "连接中断".into(),
        code: None,
    });
    assert!(out.contains("[流错误] 连接中断"), "运行错误应带标记: {out}");
    assert!(out.contains("\x1b[31m"), "运行错误应使用红色 ANSI: {out}");
}

// ── 组合渲染（模拟一次完整文本输出流） ──────────────────

#[test]
fn 组合渲染_文本流拼接为完整文本() {
    let events = [
        AguiEvent::RunStarted {
            thread_id: "42".into(),
            run_id: "run_1".into(),
            parent_run_id: None,
        },
        AguiEvent::TextMessageStart {
            message_id: "m1".into(),
            role: "assistant".into(),
        },
        AguiEvent::TextMessageContent {
            message_id: "m1".into(),
            delta: "你好，".into(),
        },
        AguiEvent::TextMessageContent {
            message_id: "m1".into(),
            delta: "世界".into(),
        },
        AguiEvent::TextMessageEnd {
            message_id: "m1".into(),
        },
        AguiEvent::RunFinished {
            thread_id: "42".into(),
            run_id: "run_1".into(),
            outcome: AguiOutcome::Success,
            stop_reason: Some("end_turn".into()),
        },
    ];
    let rendered: String = events.iter().map(render_stream_event).collect();
    assert_eq!(rendered, "你好，世界\n", "组合渲染应拼接 delta 并换行: {rendered:?}");
}

#[test]
fn 组合渲染_工具调用流_带名称与参数() {
    let events = [
        AguiEvent::ToolCallStart {
            tool_call_id: "call_1".into(),
            tool_call_name: "ask_user".into(),
        },
        AguiEvent::ToolCallArgs {
            tool_call_id: "call_1".into(),
            delta: json!({"question": "请确认"}).to_string(),
        },
        AguiEvent::ToolCallEnd {
            tool_call_id: "call_1".into(),
        },
    ];
    let rendered: String = events.iter().map(render_stream_event).collect();
    assert!(rendered.contains("[工具] ask_user"), "组合应含工具名: {rendered:?}");
    assert!(rendered.contains("question"), "组合应含参数 JSON: {rendered:?}");
}

// ── round-trip（模拟 redis 载荷反序列化后渲染） ────────────

#[test]
fn 组合渲染_反序列化agui载荷后渲染与直接构造一致() {
    // 模拟 StreamRenderer 消费路径：PUBLISH 的 JSON → AguiEnvelope → 渲染
    let payload = serde_json::to_string(&AguiEnvelope {
        event: AguiEvent::TextMessageContent {
            message_id: "m1".into(),
            delta: "你好，世界".into(),
        },
        sequence: 2,
        session_id: Some("session-uuid".into()),
        turn: Some(0),
    })
    .unwrap();
    let envelope: AguiEnvelope = serde_json::from_str(&payload).unwrap();
    let rendered = render_stream_event(&envelope.event);

    let direct = render_stream_event(&AguiEvent::TextMessageContent {
        message_id: "m1".into(),
        delta: "你好，世界".into(),
    });
    assert_eq!(rendered, direct, "反序列化路径渲染应与直接构造一致");
    assert_eq!(rendered, "你好，世界");
}

// ── Phase 2 渲染测试（P2-01 Interrupt + P2-02 TOOL_CALL_RESULT） ───

#[test]
fn interrupt_outcome_展示等待提示() {
    let out = render_stream_event(&AguiEvent::RunFinished {
        thread_id: "42".into(),
        run_id: "run_1".into(),
        outcome: AguiOutcome::Interrupt {
            interrupts: vec![crate::shared::schema::agui::AguiInterrupt {
                id: "call_1".into(),
                reason: "tool_call".into(),
                message: Some("工具「ask_user」等待审批".into()),
                tool_call_id: Some("call_1".into()),
                response_schema: None,
                metadata: None,
                expires_at: None,
            }],
        },
        stop_reason: Some("interrupt".into()),
    });
    assert!(out.contains("等待审批"), "中断应展示等待提示: {out}");
    assert!(out.contains("ask_user"), "中断应含工具名: {out}");
}

#[test]
fn success_outcome_保持静默() {
    let out = render_stream_event(&AguiEvent::RunFinished {
        thread_id: "42".into(),
        run_id: "run_1".into(),
        outcome: AguiOutcome::Success,
        stop_reason: Some("end_turn".into()),
    });
    assert!(out.is_empty(), "Success outcome 应静默: {out}");
}

#[test]
fn tool_call_result_展示工具输出() {
    let out = render_stream_event(&AguiEvent::ToolCallResult {
        message_id: "call_1".into(),
        tool_call_id: "call_1".into(),
        content: "执行成功".into(),
        role: Some("tool".into()),
    });
    assert!(out.contains("执行成功"), "工具结果应含内容: {out}");
    assert!(out.contains("→"), "工具结果应带箭头前缀: {out}");
}
