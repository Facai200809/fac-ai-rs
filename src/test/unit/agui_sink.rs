//! AG-UI 翻译层测试——stream_sink.rs 的 RunState::on_event。
//!
//! 测试重点：
//! - 内部事件 → AG-UI 事件映射正确（type / 字段直传）
//! - runId 血缘链：首轮 parentRunId = None，次轮 = 上一轮 runId
//! - StreamError 语义与 sink 清空配合（新 RunState 无血缘）
//! - sequence / sessionId / turn 扩展字段随事件携带

use crate::agent::provider::stream_sink::{EnvelopeMeta, RunState};
use crate::shared::schema::agui::{AguiEnvelope, AguiEvent, AguiInterrupt, AguiOutcome};
use crate::shared::schema::stream::{AgentStreamEvent, SuspendedCallData};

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

// ── AG-UI run 生命周期（整 loop 一个 run）──

#[test]
fn 首轮streamstart_分配runid且无parent_run_id() {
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
fn 多轮loop中后续streamstart被抑制不发run_started() {
    // AG-UI 的 run = 整个 loop，后续轮次的 StreamStart 不应发新 RUN_STARTED。
    // 模拟：首轮 StreamStart → tool_use StreamEnd → 第二轮 StreamStart（应抑制）
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart); // 首轮：发 RUN_STARTED
    run.on_event(&meta(1), &AgentStreamEvent::StreamEnd {
        stop_reason: "tool_use".into(),
    }); // tool_use：抑制

    let second = run.on_event(&meta(10), &AgentStreamEvent::StreamStart);
    assert!(
        second.is_empty(),
        "同一 loop 内后续 StreamStart 不应产出 RUN_STARTED"
    );
}

#[test]
fn loop结束后新streamstart触发新run_started() {
    // end_turn 结束后 run_id 被清空，下一次 loop 的首个 StreamStart 应触发新 RUN_STARTED
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);
    let first = run.on_event(&meta(1), &AgentStreamEvent::StreamEnd {
        stop_reason: "end_turn".into(),
    });
    assert_eq!(first.len(), 1); // RUN_FINISHED

    // 新 loop
    let second = run.on_event(&meta(10), &AgentStreamEvent::StreamStart);
    assert_eq!(second.len(), 1, "新 loop 首个 StreamStart 应触发 RUN_STARTED");
    match run_started(&second[0]) {
        AguiEvent::RunStarted { parent_run_id, .. } => {
            assert!(parent_run_id.is_none(), "新 loop 无血缘关系");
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
fn 流正常结束_endturn映射为run_finished且outcome成功stop_reason挂扩展字段() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let end = run.on_event(&meta(42), &AgentStreamEvent::StreamEnd {
        stop_reason: "end_turn".into(),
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
            assert_eq!(stop_reason.as_deref(), Some("end_turn"));
        }
        _ => panic!("期望 RUN_FINISHED"),
    }
}

#[test]
fn 流工具调用结束_tooluse不映射为run_finished() {
    // tool_use 表示模型请求工具调用，loop 将继续——StreamEnd 不应产出 RUN_FINISHED，
    // 否则 SSE bridge 会在第一轮 tool_use 后提前关闭连接（历史 BUG）
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let end = run.on_event(&meta(42), &AgentStreamEvent::StreamEnd {
        stop_reason: "tool_use".into(),
    });
    assert!(
        end.is_empty(),
        "tool_use 的 StreamEnd 不应产出任何 AG-UI 事件"
    );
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

#[test]
fn 补偿streamend在run_id已空时被抑制防重复() {
    // 模拟 loop 引擎在 end_turn 后补发 StreamEnd（去重场景）
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);
    run.on_event(&meta(1), &AgentStreamEvent::StreamEnd {
        stop_reason: "end_turn".into(),
    }); // → RUN_FINISHED，run_id 清空

    // 补偿 StreamEnd（loop 引擎发出）
    let dup = run.on_event(&meta(99), &AgentStreamEvent::StreamEnd {
        stop_reason: "end_turn".into(),
    });
    assert!(dup.is_empty(), "run_id 已空时 StreamEnd 必须被抑制，防止重复 RUN_FINISHED");
}

#[test]
fn 补偿streamend在tool_use后能正常发出run_finished() {
    // 模拟预算耗尽 / 终止工具场景：最后是 tool_use，loop 引擎补发终态事件
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);
    run.on_event(&meta(1), &AgentStreamEvent::StreamEnd {
        stop_reason: "tool_use".into(),
    }); // 抑制，run_id 仍在

    let comp = run.on_event(&meta(99), &AgentStreamEvent::StreamEnd {
        stop_reason: "end_turn".into(),
    });
    assert_eq!(comp.len(), 1, "run_id 仍在时补偿 StreamEnd 应发出 RUN_FINISHED");
    assert!(matches!(run_started(&comp[0]), AguiEvent::RunFinished { .. }));
}

#[test]
fn 完整多轮loop事件序列() {
    // 模拟：turn 1 (tool_use) → turn 2 (tool_use) → turn 3 (end_turn)
    // 预期事件序列：RUN_STARTED, TEXT*, TOOL*, TEXT*, TOOL*, TEXT*, RUN_FINISHED
    let mut run = RunState::new();
    let mut all = vec![];

    // Turn 1
    all.extend(run.on_event(&meta(0), &AgentStreamEvent::StreamStart));
    all.extend(run.on_event(&meta(1), &AgentStreamEvent::TextStart {
        message_id: "t1".into(),
        meta: None,
    }));
    all.extend(run.on_event(&meta(2), &AgentStreamEvent::TextEnd {
        message_id: "t1".into(),
        whole: None,
    }));
    all.extend(run.on_event(&meta(3), &AgentStreamEvent::ToolStart {
        message_id: "c1".into(),
        tool_name: "search".into(),
    }));
    all.extend(run.on_event(&meta(4), &AgentStreamEvent::ToolEnd {
        message_id: "c1".into(),
    }));
    all.extend(run.on_event(&meta(5), &AgentStreamEvent::StreamEnd {
        stop_reason: "tool_use".into(),
    }));

    // Turn 2
    all.extend(run.on_event(&meta(6), &AgentStreamEvent::StreamStart));
    all.extend(run.on_event(&meta(7), &AgentStreamEvent::StreamEnd {
        stop_reason: "tool_use".into(),
    }));

    // Turn 3
    all.extend(run.on_event(&meta(8), &AgentStreamEvent::StreamStart));
    all.extend(run.on_event(&meta(9), &AgentStreamEvent::TextStart {
        message_id: "t3".into(),
        meta: None,
    }));
    all.extend(run.on_event(&meta(10), &AgentStreamEvent::TextEnd {
        message_id: "t3".into(),
        whole: None,
    }));
    all.extend(run.on_event(&meta(11), &AgentStreamEvent::StreamEnd {
        stop_reason: "end_turn".into(),
    }));

    let types: Vec<&str> = all
        .iter()
        .map(|e| match &e.event {
            AguiEvent::RunStarted { .. } => "RUN_STARTED",
            AguiEvent::TextMessageStart { .. } => "TEXT_MESSAGE_START",
            AguiEvent::TextMessageEnd { .. } => "TEXT_MESSAGE_END",
            AguiEvent::ToolCallStart { .. } => "TOOL_CALL_START",
            AguiEvent::ToolCallEnd { .. } => "TOOL_CALL_END",
            AguiEvent::RunFinished { .. } => "RUN_FINISHED",
            other => panic!("序列中出现意外事件 {other:?}"),
        })
        .collect();

    assert_eq!(
        types,
        vec![
            // Turn 1 — RUN_STARTED 仅出现一次
            "RUN_STARTED",
            "TEXT_MESSAGE_START",
            "TEXT_MESSAGE_END",
            "TOOL_CALL_START",
            "TOOL_CALL_END",
            // StreamEnd (tool_use) 抑制
            // Turn 2 — StreamStart 抑制，StreamEnd (tool_use) 抑制
            // Turn 3 — StreamStart 抑制
            "TEXT_MESSAGE_START",
            "TEXT_MESSAGE_END",
            "RUN_FINISHED", // StreamEnd (end_turn) → 唯一的 RUN_FINISHED
        ]
    );
}

// ── Custom → RAW 翻译（plan 10 ArtifactSink 专用） ──

#[test]
fn custom事件_翻译为raw且source为artifact() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let customs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Custom {
            source: "artifact".into(),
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
            source: "artifact".into(),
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

// ── Phase 2 事件翻译测试（P2-01~P2-04） ────────────────────

// ── P2-01: Interrupt ──

#[test]
fn 挂起事件_翻译为_run_finished_interrupt() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "call_01J".into(),
                tool_name: "ask_user".into(),
                args: serde_json::json!({"question": "确认?"}),
            }],
        },
    );

    assert_eq!(evs.len(), 1);
    match &evs[0].event {
        AguiEvent::RunFinished {
            outcome,
            stop_reason,
            ..
        } => {
            assert_eq!(stop_reason.as_deref(), Some("interrupt"));
            match outcome {
                AguiOutcome::Interrupt { interrupts } => {
                    assert_eq!(interrupts.len(), 1);
                }
                _ => panic!("期望 Interrupt outcome"),
            }
        }
        other => panic!("期望 RUN_FINISHED，实际 {other:?}"),
    }
}

#[test]
fn interrupt_的_id_等于_tool_use_id() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "call_xyz".into(),
                tool_name: "dangerous_action".into(),
                args: serde_json::json!({}),
            }],
        },
    );

    if let AguiEvent::RunFinished {
        outcome: AguiOutcome::Interrupt { interrupts },
        ..
    } = &evs[0].event
    {
        assert_eq!(interrupts[0].id, "call_xyz");
        assert_eq!(interrupts[0].tool_call_id.as_deref(), Some("call_xyz"));
    } else {
        panic!("期望 Interrupt outcome");
    }
}

#[test]
fn ask_user的input_required不设置tool_call_id() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "call_abc".into(),
                tool_name: "ask_user".into(),
                args: serde_json::json!({"question": "?"}),
            }],
        },
    );

    if let AguiEvent::RunFinished {
        outcome: AguiOutcome::Interrupt { interrupts },
        ..
    } = &evs[0].event
    {
        // AG-UI 官方语义：input_required 不绑定工具审计链路，toolCallId 应为 None
        assert_eq!(interrupts[0].reason, "input_required");
        assert!(interrupts[0].tool_call_id.is_none());
    } else {
        panic!("期望 Interrupt outcome");
    }
}

// ── AG-UI Reason taxonomy 分类测试 ──

#[test]
fn ask_user的interrupt_reason为input_required() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "c1".into(),
                tool_name: "ask_user".into(),
                args: serde_json::json!({"question": "?"}),
            }],
        },
    );

    if let AguiEvent::RunFinished {
        outcome: AguiOutcome::Interrupt { interrupts },
        ..
    } = &evs[0].event
    {
        assert_eq!(interrupts[0].reason, "input_required");
    } else {
        panic!("期望 Interrupt outcome");
    }
}

#[test]
fn 非ask_user工具的interrupt_reason为tool_call() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "c1".into(),
                tool_name: "dangerous_action".into(),
                args: serde_json::json!({}),
            }],
        },
    );

    if let AguiEvent::RunFinished {
        outcome: AguiOutcome::Interrupt { interrupts },
        ..
    } = &evs[0].event
    {
        assert_eq!(interrupts[0].reason, "tool_call");
    } else {
        panic!("期望 Interrupt outcome");
    }
}

// ── metadata 透传 + responseSchema 生成测试 ──

#[test]
fn ask_user的interrupt透传metadata() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "c1".into(),
                tool_name: "ask_user".into(),
                args: serde_json::json!({
                    "question": "选择部署环境",
                    "type": "single_select",
                    "options": ["dev", "prod"]
                }),
            }],
        },
    );

    if let AguiEvent::RunFinished {
        outcome: AguiOutcome::Interrupt { interrupts },
        ..
    } = &evs[0].event
    {
        let meta = interrupts[0]
            .metadata
            .as_ref()
            .expect("interrupt 应通过 metadata 透传工具参数");
        assert_eq!(meta["type"], "single_select");
        assert_eq!(meta["options"], serde_json::json!(["dev", "prod"]));
    } else {
        panic!("期望 Interrupt outcome");
    }
}

#[test]
fn ask_user单选题生成enum_response_schema() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "c1".into(),
                tool_name: "ask_user".into(),
                args: serde_json::json!({
                    "question": "选环境",
                    "type": "single_select",
                    "options": ["dev", "staging", "prod"]
                }),
            }],
        },
    );

    if let AguiEvent::RunFinished {
        outcome: AguiOutcome::Interrupt { interrupts },
        ..
    } = &evs[0].event
    {
        let schema = interrupts[0]
            .response_schema
            .as_ref()
            .expect("单选题应生成 responseSchema");
        assert_eq!(schema["type"], "string");
        assert_eq!(
            schema["enum"],
            serde_json::json!(["dev", "staging", "prod"])
        );
    } else {
        panic!("期望 Interrupt outcome");
    }
}

#[test]
fn ask_user多选题生成array_enum_response_schema() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "c1".into(),
                tool_name: "ask_user".into(),
                args: serde_json::json!({
                    "question": "选模块",
                    "type": "multi_select",
                    "options": ["auth", "payment"]
                }),
            }],
        },
    );

    if let AguiEvent::RunFinished {
        outcome: AguiOutcome::Interrupt { interrupts },
        ..
    } = &evs[0].event
    {
        let schema = interrupts[0]
            .response_schema
            .as_ref()
            .expect("多选题应生成 responseSchema");
        assert_eq!(schema["type"], "array");
        assert_eq!(schema["items"]["type"], "string");
        assert_eq!(
            schema["items"]["enum"],
            serde_json::json!(["auth", "payment"])
        );
    } else {
        panic!("期望 Interrupt outcome");
    }
}

#[test]
fn ask_user简答题生成string_response_schema() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "c1".into(),
                tool_name: "ask_user".into(),
                args: serde_json::json!({"question": "请输入用户名"}),
            }],
        },
    );

    if let AguiEvent::RunFinished {
        outcome: AguiOutcome::Interrupt { interrupts },
        ..
    } = &evs[0].event
    {
        let schema = interrupts[0]
            .response_schema
            .as_ref()
            .expect("简答题应生成 responseSchema");
        assert_eq!(schema["type"], "string");
    } else {
        panic!("期望 Interrupt outcome");
    }
}

#[test]
fn ask_user的interrupt_message为question() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "c1".into(),
                tool_name: "ask_user".into(),
                args: serde_json::json!({"question": "请提供用户名"}),
            }],
        },
    );

    if let AguiEvent::RunFinished {
        outcome: AguiOutcome::Interrupt { interrupts },
        ..
    } = &evs[0].event
    {
        assert_eq!(interrupts[0].message.as_deref(), Some("请提供用户名"));
    } else {
        panic!("期望 Interrupt outcome");
    }
}

#[test]
fn interrupt_后_run_id_清空_确保下次_run_started() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);
    run.on_event(
        &meta(1),
        &AgentStreamEvent::Suspended {
            suspended_calls: vec![SuspendedCallData {
                tool_use_id: "c1".into(),
                tool_name: "ask_user".into(),
                args: serde_json::json!({}),
            }],
        },
    );

    // run_id 已清空 → 新 StreamStart 应触发 RUN_STARTED
    let evs = run.on_event(&meta(10), &AgentStreamEvent::StreamStart);
    assert_eq!(evs.len(), 1, "新 StreamStart 应触发 RUN_STARTED");
    assert!(matches!(run_started(&evs[0]), AguiEvent::RunStarted { .. }));
}

// ── P2-02: TOOL_CALL_RESULT ──

#[test]
fn 工具结果_翻译为_tool_call_result() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::ToolResult {
            tool_call_id: "call_01J".into(),
            content: "执行成功".into(),
            is_error: false,
        },
    );

    assert_eq!(evs.len(), 1);
    match &evs[0].event {
        AguiEvent::ToolCallResult {
            message_id,
            tool_call_id,
            content,
            role,
        } => {
            assert_eq!(message_id, "call_01J");
            assert_eq!(tool_call_id, "call_01J");
            assert_eq!(content, "执行成功");
            assert_eq!(role.as_deref(), Some("tool"));
        }
        other => panic!("期望 TOOL_CALL_RESULT，实际 {other:?}"),
    }
}

// ── P2-04: MESSAGES_SNAPSHOT ──

#[test]
fn 消息快照_翻译为_messages_snapshot() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let msgs = vec![
        serde_json::json!({"id": "m1", "role": "user", "content": "你好"}),
        serde_json::json!({"id": "m2", "role": "assistant", "content": "世界"}),
    ];

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::MessagesSnapshot {
            messages: msgs.clone(),
        },
    );

    assert_eq!(evs.len(), 1);
    match &evs[0].event {
        AguiEvent::MessagesSnapshot { messages } => {
            assert_eq!(messages, &msgs);
        }
        other => panic!("期望 MESSAGES_SNAPSHOT，实际 {other:?}"),
    }
}

// ── P2-03: STATE_SNAPSHOT / STATE_DELTA ──

#[test]
fn 状态快照_翻译为_state_snapshot() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let snapshot = serde_json::json!({"key": "value"});

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::StateSnapshot {
            snapshot: snapshot.clone(),
        },
    );

    assert_eq!(evs.len(), 1);
    match &evs[0].event {
        AguiEvent::StateSnapshot { snapshot: s } => {
            assert_eq!(s, &snapshot);
        }
        other => panic!("期望 STATE_SNAPSHOT，实际 {other:?}"),
    }
}

#[test]
fn 状态增量_翻译为_state_delta() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let delta = vec![serde_json::json!({"op": "replace", "path": "/key", "value": "new"})];

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::StateDelta {
            delta: delta.clone(),
        },
    );

    assert_eq!(evs.len(), 1);
    match &evs[0].event {
        AguiEvent::StateDelta { delta: d } => {
            assert_eq!(d, &delta);
        }
        other => panic!("期望 STATE_DELTA，实际 {other:?}"),
    }
}

// ── ADR-028：产物单发事件 Custom → RAW 翻译（复用既有通道，回归锁）──

#[test]
fn 产物单发事件翻译为RAW() {
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Custom {
            source: "artifact".into(),
            event_type: "artifact-file-written".into(),
            payload: serde_json::json!({ "path": "data.json" }),
        },
    );

    // 单发（非三段式）：恰好一条 RAW 事件
    assert_eq!(evs.len(), 1);
    match &evs[0].event {
        AguiEvent::Raw { event, source } => {
            // payload 合并进 event 顶层（type + path 平铺）
            assert_eq!(event["type"], "artifact-file-written");
            assert_eq!(event["path"], "data.json");
            assert_eq!(source.as_deref(), Some("artifact"), "source 固定为 artifact");
        }
        other => panic!("期望 RAW，实际 {other:?}"),
    }
}

// ════════════════════════════════════════════════════════════════
// ADR-025：协作式停止终态事件（RUN_FINISHED stopReason = "stopped"）
// ════════════════════════════════════════════════════════════════

#[test]
fn stream_end_stopped_翻译为run_finished_stop_reason() {
    // RunState::on_event(StreamEnd{stop_reason:"stopped"}) →
    //   AguiEvent::RunFinished { outcome: Success, stop_reason: Some("stopped") }
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart); // 分配 runId

    let evs = run.on_event(&meta(1), &AgentStreamEvent::StreamEnd {
        stop_reason: "stopped".into(),
    });
    assert_eq!(evs.len(), 1, "停止应产出 RUN_FINISHED");
    match run_started(&evs[0]) {
        AguiEvent::RunFinished {
            outcome,
            stop_reason,
            ..
        } => {
            assert!(
                matches!(outcome, AguiOutcome::Success),
                "outcome 必须为官方 success 枚举（ADR-012：停止表达走 passthrough stopReason）"
            );
            assert_eq!(stop_reason.as_deref(), Some("stopped"));
        }
        other => panic!("期望 RUN_FINISHED，实际 {other:?}"),
    }
}

#[test]
fn 非产物custom事件仍走RAW通道() {
    // 标题更新等其他 Custom 事件不受影响（通道通用性回归）
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);

    let evs = run.on_event(
        &meta(1),
        &AgentStreamEvent::Custom {
            source: "title".into(),
            event_type: "title-updated".into(),
            payload: serde_json::json!({ "title": "新标题" }),
        },
    );

    assert_eq!(evs.len(), 1);
    match &evs[0].event {
        AguiEvent::Raw { event, source } => {
            assert_eq!(event["type"], "title-updated");
            assert_eq!(event["title"], "新标题");
            assert_eq!(source.as_deref(), Some("title"));
        }
        other => panic!("期望 RAW，实际 {other:?}"),
    }
}

#[test]
fn stream_end_stopped_后新loop可再发run_started() {
    // 停止与其他终态（end_turn）同构：run_id 清空，下一次 loop 可重新开始
    let mut run = RunState::new();
    run.on_event(&meta(0), &AgentStreamEvent::StreamStart);
    let finished = run.on_event(&meta(1), &AgentStreamEvent::StreamEnd {
        stop_reason: "stopped".into(),
    });
    assert_eq!(finished.len(), 1);

    let again = run.on_event(&meta(10), &AgentStreamEvent::StreamStart);
    assert_eq!(again.len(), 1, "停止后新 loop 首个 StreamStart 应触发新 RUN_STARTED");
}
