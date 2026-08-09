//! AG-UI 翻译层测试——stream_sink.rs 的 RunState::on_event。
//!
//! 测试重点：
//! - 内部事件 → AG-UI 事件映射正确（type / 字段直传）
//! - runId 血缘链：首轮 parentRunId = None，次轮 = 上一轮 runId
//! - StreamError 语义与 sink 清空配合（新 RunState 无血缘）
//! - sequence / sessionId / turn 扩展字段随事件携带

use crate::agent::provider::stream_sink::{EnvelopeMeta, RunState};
use crate::shared::schema::agui::{AguiEnvelope, AguiEvent, AguiOutcome};
use crate::shared::schema::stream::AgentStreamEvent;

/// 构造翻译上下文（conversation_id = 42，session = "session-uuid"）
fn meta(sequence: u64) -> EnvelopeMeta {
    EnvelopeMeta {
        conversation_id: 42,
        session_id: "session-uuid".into(),
        turn: 0,
        sequence,
    }
}

fn run_started(ev: &AguiEnvelope) -> &AguiEvent {
    &ev.event
}

// ── runId 血缘链 ──

#[test]
fn 首轮run_started_分配runid且无parent_run_id() {
    let mut run = RunState::new();
    let evs = run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    assert_eq!(evs.len(), 1);
    match run_started(&evs[0]) {
        AguiEvent::RunStarted {
            thread_id,
            run_id,
            parent_run_id,
        } => {
            assert_eq!(thread_id, "42");
            assert!(run_id.starts_with("run_"));
            assert!(parent_run_id.is_none());
        }
        other => panic!("期望 RUN_STARTED，实际 {other:?}"),
    }
}

#[test]
fn 第二轮run_started_parent_run_id为上一轮runid() {
    let mut run = RunState::new();
    let first = run.on_event(&meta(0), &AgentStreamEvent::StreamStart);
    let first_run_id = match run_started(&first[0]) {
        AguiEvent::RunStarted { run_id, .. } => run_id.clone(),
        _ => panic!("期望 RUN_STARTED"),
    };

    let second = run.on_event(&meta(10), &AgentStreamEvent::StreamStart);
    match run_started(&second[0]) {
        AguiEvent::RunStarted {
            run_id,
            parent_run_id,
            ..
        } => {
            assert_ne!(run_id, &first_run_id, "每轮应分配新 runId");
            assert_eq!(parent_run_id.as_deref(), Some(first_run_id.as_str()));
        }
        _ => panic!("期望 RUN_STARTED"),
    }
}

// ── 文本生命周期映射 ──

#[test]
fn 文本三段式_映射为text_message系列且role为assistant() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let start = run.on_event(&meta(1), &AgentStreamEvent::TextStart {
        message_id: "m1".into(),
        meta: None,
    });
    match run_started(&start[0]) {
        AguiEvent::TextMessageStart { message_id, role } => {
            assert_eq!(message_id, "m1");
            assert_eq!(role, "assistant");
        }
        _ => panic!("期望 TEXT_MESSAGE_START"),
    }

    let delta = run.on_event(&meta(2), &AgentStreamEvent::TextDelta {
        message_id: "m1".into(),
        delta: "你好".into(),
    });
    match run_started(&delta[0]) {
        AguiEvent::TextMessageContent { message_id, delta } => {
            assert_eq!(message_id, "m1");
            assert_eq!(delta, "你好");
        }
        _ => panic!("期望 TEXT_MESSAGE_CONTENT"),
    }

    let end = run.on_event(&meta(3), &AgentStreamEvent::TextEnd {
        message_id: "m1".into(),
        whole: Some("你好，世界".into()),
    });
    match run_started(&end[0]) {
        AguiEvent::TextMessageEnd { message_id } => assert_eq!(message_id, "m1"),
        _ => panic!("期望 TEXT_MESSAGE_END"),
    }
}

// ── 推理生命周期映射 ──

#[test]
fn 推理三段式_映射为reasoning_message系列且role为reasoning() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let start = run.on_event(&meta(1), &AgentStreamEvent::ReasonStart {
        message_id: "r1".into(),
    });
    match run_started(&start[0]) {
        AguiEvent::ReasoningMessageStart { message_id, role } => {
            assert_eq!(message_id, "r1");
            assert_eq!(role, "reasoning");
        }
        _ => panic!("期望 REASONING_MESSAGE_START"),
    }

    let delta = run.on_event(&meta(2), &AgentStreamEvent::ReasonDelta {
        message_id: "r1".into(),
        delta: "用户想要……".into(),
    });
    match run_started(&delta[0]) {
        AguiEvent::ReasoningMessageContent { message_id, delta } => {
            assert_eq!(message_id, "r1");
            assert_eq!(delta, "用户想要……");
        }
        _ => panic!("期望 REASONING_MESSAGE_CONTENT"),
    }

    let end = run.on_event(&meta(3), &AgentStreamEvent::ReasonEnd {
        message_id: "r1".into(),
    });
    match run_started(&end[0]) {
        AguiEvent::ReasoningMessageEnd { message_id } => assert_eq!(message_id, "r1"),
        _ => panic!("期望 REASONING_MESSAGE_END"),
    }
}

// ── 工具调用生命周期映射 ──

#[test]
fn 工具三段式_映射为tool_call系列且toolcallid等于message_id() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let start = run.on_event(&meta(1), &AgentStreamEvent::ToolStart {
        message_id: "call_01J".into(),
        tool_name: "search_web".into(),
    });
    match run_started(&start[0]) {
        AguiEvent::ToolCallStart {
            tool_call_id,
            tool_call_name,
        } => {
            assert_eq!(tool_call_id, "call_01J");
            assert_eq!(tool_call_name, "search_web");
        }
        _ => panic!("期望 TOOL_CALL_START"),
    }

    let args = run.on_event(&meta(2), &AgentStreamEvent::ToolDelta {
        message_id: "call_01J".into(),
        delta: "{\"query\":\"北".into(),
    });
    match run_started(&args[0]) {
        AguiEvent::ToolCallArgs {
            tool_call_id,
            delta,
        } => {
            assert_eq!(tool_call_id, "call_01J");
            assert_eq!(delta, "{\"query\":\"北");
        }
        _ => panic!("期望 TOOL_CALL_ARGS"),
    }

    let end = run.on_event(&meta(3), &AgentStreamEvent::ToolEnd {
        message_id: "call_01J".into(),
    });
    match run_started(&end[0]) {
        AguiEvent::ToolCallEnd { tool_call_id } => assert_eq!(tool_call_id, "call_01J"),
        _ => panic!("期望 TOOL_CALL_END"),
    }
}

// ── 流结束与错误 ──

#[test]
fn 流正常结束_映射为run_finished且outcome成功stop_reason挂扩展字段() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let end = run.on_event(&meta(42), &AgentStreamEvent::StreamEnd {
        stop_reason: "tool_use".into(),
    });
    match run_started(&end[0]) {
        AguiEvent::RunFinished {
            thread_id,
            run_id,
            outcome,
            stop_reason,
        } => {
            assert_eq!(thread_id, "42");
            assert!(run_id.starts_with("run_"));
            assert_eq!(outcome, &AguiOutcome::Success);
            assert_eq!(stop_reason.as_deref(), Some("tool_use"));
        }
        _ => panic!("期望 RUN_FINISHED"),
    }
}

#[test]
fn 流错误_映射为run_error且无thread_id_run_id() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let err = run.on_event(&meta(43), &AgentStreamEvent::StreamError {
        error: "provider timeout".into(),
    });
    match run_started(&err[0]) {
        AguiEvent::RunError { message, code } => {
            assert_eq!(message, "provider timeout");
            assert!(code.is_none());
        }
        _ => panic!("期望 RUN_ERROR"),
    }
}

#[test]
fn 流错误后新run状态_无血缘parent_run_id为none() {
    // 模拟 sink 行为：StreamError 后 run 被清空，下轮 StreamStart 用新 RunState
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);
    run.on_event(&meta(43), &AgentStreamEvent::StreamError {
        error: "boom".into(),
    });

    let mut fresh = RunState::new();
    let evs = fresh.on_event(&meta(44), &AgentStreamEvent::StreamStart);
    match run_started(&evs[0]) {
        AguiEvent::RunStarted { parent_run_id, .. } => assert!(parent_run_id.is_none()),
        _ => panic!("期望 RUN_STARTED"),
    }
}

// ── 扩展字段 ──

#[test]
fn 每个事件_携带sequence_session_id_turn扩展字段() {
    let mut run = RunState::new();
    let evs = run.on_event(&meta(7), &AgentStreamEvent::TextDelta {
        message_id: "m1".into(),
        delta: "x".into(),
    });

    assert_eq!(evs[0].sequence, 7);
    assert_eq!(evs[0].session_id.as_deref(), Some("session-uuid"));
    assert_eq!(evs[0].turn, Some(0));
}

#[test]
fn 完整序列_事件类型顺序与映射一致() {
    let mut run = RunState::new();
    let mut all = vec![];
    all.extend(run.on_event(&meta(0), &AgentStreamEvent::StreamStart));
    all.extend(run.on_event(&meta(1), &AgentStreamEvent::TextStart {
        message_id: "m1".into(),
        meta: None,
    }));
    all.extend(run.on_event(&meta(2), &AgentStreamEvent::TextDelta {
        message_id: "m1".into(),
        delta: "你好".into(),
    }));
    all.extend(run.on_event(&meta(3), &AgentStreamEvent::TextEnd {
        message_id: "m1".into(),
        whole: None,
    }));
    all.extend(run.on_event(&meta(4), &AgentStreamEvent::StreamEnd {
        stop_reason: "end_turn".into(),
    }));

    let types: Vec<&str> = all
        .iter()
        .map(|e| match &e.event {
            AguiEvent::RunStarted { .. } => "RUN_STARTED",
            AguiEvent::TextMessageStart { .. } => "TEXT_MESSAGE_START",
            AguiEvent::TextMessageContent { .. } => "TEXT_MESSAGE_CONTENT",
            AguiEvent::TextMessageEnd { .. } => "TEXT_MESSAGE_END",
            AguiEvent::RunFinished { .. } => "RUN_FINISHED",
            other => panic!("序列中出现意外事件 {other:?}"),
        })
        .collect();
    assert_eq!(
        types,
        vec![
            "RUN_STARTED",
            "TEXT_MESSAGE_START",
            "TEXT_MESSAGE_CONTENT",
            "TEXT_MESSAGE_END",
            "RUN_FINISHED",
        ]
    );
    // sequence 全局递增
    let seqs: Vec<u64> = all.iter().map(|e| e.sequence).collect();
    assert_eq!(seqs, vec![0, 1, 2, 3, 4]);
}

// ── Custom → RAW 翻译（plan 10 ArtifactSink 专用） ──

#[test]
fn custom事件_翻译为raw且source为artifact() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let customs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Custom {
            event_type: "artifact-class-plan-start".into(),
            payload: serde_json::json!({ "artifactId": "artifact_abc123" }),
        },
    );

    assert_eq!(customs.len(), 1);
    match &customs[0].event {
        AguiEvent::Raw { event, source } => {
            assert_eq!(event["type"], "artifact-class-plan-start");
            assert_eq!(event["artifactId"], "artifact_abc123");
            assert_eq!(source.as_deref(), Some("artifact"));
        }
        other => panic!("期望 RAW，实际 {other:?}"),
    }
}

#[test]
fn custom事件_content合并payload字段到raw_event() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let customs = run.on_event(
        &meta(2),
        &AgentStreamEvent::Custom {
            event_type: "artifact-class-plan-content".into(),
            payload: serde_json::json!({
                "artifactId": "artifact_abc123",
                "delta": "<html>"
            }),
        },
    );

    assert_eq!(customs.len(), 1);
    match &customs[0].event {
        AguiEvent::Raw { event, .. } => {
            assert_eq!(event["type"], "artifact-class-plan-content");
            assert_eq!(event["delta"], "<html>");
        }
        _ => panic!("期望 RAW"),
    }
}
