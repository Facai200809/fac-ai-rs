//! ArtifactProcessor 状态机测试——artifact_processor.rs。
//!
//! 测试重点：
//! - 匹配成功完整流程（ToolStart → ToolDelta×20 → ToolEnd）
//! - tool_name 不匹配 → 无产物事件
//! - args 不匹配 → 无产物事件
//! - 积累不足（delta_count < 阈值）→ 不触发
//! - StreamError 清空 tracker
//! - 多工具并发跟踪
//! - 独立 artifact_id

// 旧产物机制（ADR-013）行为回归保护——被测类型已被 ADR-028 标记废弃，测试豁免编译告警
#![allow(deprecated)]


use crate::agent::provider::artifact_processor::ArtifactProcessor;
use crate::shared::schema::artifact::{ArtifactRule, MatchCondition, OutputConfig};
use crate::shared::schema::stream::AgentStreamEvent;

/// 构造测试用规则：匹配 write_artifact_file + type=class-plan，输出前缀 artifact-class-plan，流字段 content
fn test_rule() -> ArtifactRule {
    ArtifactRule {
        match_: MatchCondition {
            tool_name: "write_artifact_file".into(),
            args: serde_json::json!({"type": "class-plan"})
                .as_object()
                .unwrap()
                .clone(),
        },
        output: OutputConfig {
            event_prefix: "artifact-class-plan".into(),
            stream_field: Some("content".into()),
        },
    }
}

fn tool_start(id: &str, name: &str) -> AgentStreamEvent {
    AgentStreamEvent::ToolStart {
        message_id: id.into(),
        tool_name: name.into(),
    }
}

fn tool_delta(id: &str, delta: &str) -> AgentStreamEvent {
    AgentStreamEvent::ToolDelta {
        message_id: id.into(),
        delta: delta.into(),
    }
}

fn tool_end(id: &str) -> AgentStreamEvent {
    AgentStreamEvent::ToolEnd { message_id: id.into() }
}

fn extract_custom(ev: &AgentStreamEvent) -> (&str, &serde_json::Value) {
    match ev {
        AgentStreamEvent::Custom {
            event_type,
            payload,
            ..
        } => (event_type, payload),
        _ => panic!("期望 Custom 事件，实际 {ev:?}"),
    }
}

/// 向 processor 发送 N 次 delta（每次 delta 为指定字符串）
fn send_deltas(proc: &mut ArtifactProcessor, id: &str, delta: &str, count: usize) -> Vec<AgentStreamEvent> {
    let mut all = vec![];
    for _ in 0..count {
        all.extend(proc.process(&tool_delta(id, delta)));
    }
    all
}

#[test]
fn 匹配成功完整流程_start_content_end() {
    let mut proc = ArtifactProcessor::new(vec![test_rule()]);

    // ToolStart
    let out = proc.process(&tool_start("call_1", "write_artifact_file"));
    assert!(out.is_empty(), "ToolStart 不应产出事件");

    // 发送 19 次空 delta（积累 delta_count 到 19）
    let out = send_deltas(&mut proc, "call_1", "", 19);
    assert!(out.is_empty(), "积累不足时不应产出事件");

    // 第 20 次 delta 带完整 JSON（delta_count = 20，阈值倍数触发检查）
    let full_json = r#"{"type":"class-plan","content":"Hello","filename":"test.html"}"#;
    let out = proc.process(&tool_delta("call_1", full_json));
    assert_eq!(out.len(), 1, "阈值到达且匹配成功应产出 start 事件");
    let (etype, payload) = extract_custom(&out[0]);
    assert_eq!(etype, "artifact-class-plan-start");
    assert!(payload["artifactId"].is_string(), "start 事件应带 artifactId");

    // 后续 delta 无额外内容（实际场景 ToolEnd 紧跟最后一个完整 JSON delta）

    // ToolEnd → 产出 end 事件，解压完整 args
    let end_events = proc.process(&tool_end("call_1"));
    assert_eq!(end_events.len(), 1, "ToolEnd 应产出 1 个 end 事件");
    let (etype, payload) = extract_custom(&end_events[0]);
    assert_eq!(etype, "artifact-class-plan-end");
    assert!(payload["artifactId"].is_string(), "end 事件应带 artifactId");
    assert_eq!(payload["type"], "class-plan", "end 事件应解压完整 args");
    assert_eq!(payload["filename"], "test.html");
}

#[test]
fn tool_name不匹配_无产物事件() {
    let mut proc = ArtifactProcessor::new(vec![test_rule()]);
    proc.process(&tool_start("call_1", "other_tool"));
    let out = send_deltas(&mut proc, "call_1", r#"{"x":"y"}"#, 25);
    let end_out = proc.process(&tool_end("call_1"));
    assert!(out.is_empty(), "tool_name 不匹配不应产出任何事件");
    assert!(end_out.is_empty());
}

#[test]
fn args不匹配_放弃后无产物事件() {
    let mut proc = ArtifactProcessor::new(vec![test_rule()]);
    proc.process(&tool_start("call_1", "write_artifact_file"));
    // 发送完整但不匹配的 JSON（type=data-report 而非 class-plan）
    // 19 次空 delta + 1 次完整 JSON
    send_deltas(&mut proc, "call_1", "", 19);
    let out = proc.process(&tool_delta(
        "call_1",
        r#"{"type":"data-report","content":"x"}"#,
    ));
    assert!(out.is_empty(), "args 不匹配时阈值到达不应产出 start");
    let end_out = proc.process(&tool_end("call_1"));
    assert!(end_out.is_empty(), "args 不匹配后 ToolEnd 不应产出 end");
}

#[test]
fn 积累不足未触发() {
    let mut proc = ArtifactProcessor::new(vec![test_rule()]);
    proc.process(&tool_start("call_1", "write_artifact_file"));
    // 只发 5 个 delta（< 阈值 20）
    let out = send_deltas(
        &mut proc,
        "call_1",
        r#"{"type":"class-plan","content":"x"}"#,
        5,
    );
    assert!(out.is_empty(), "积累不足时不应触发匹配");
    let end_out = proc.process(&tool_end("call_1"));
    assert!(end_out.is_empty(), "积累不足时 ToolEnd 也不应产出");
}

#[test]
fn stream_error清空tracker() {
    let mut proc = ArtifactProcessor::new(vec![test_rule()]);
    proc.process(&tool_start("call_1", "write_artifact_file"));
    send_deltas(&mut proc, "call_1", r#"{"type":"x"}"#, 10);
    // StreamError → 清空 tracker
    proc.process(&AgentStreamEvent::StreamError {
        error: "boom".into(),
    });
    // ToolEnd 不应产出（已被清空）
    let out = proc.process(&tool_end("call_1"));
    assert!(out.is_empty(), "StreamError 清空后 ToolEnd 不应产出");
}

#[test]
fn 多工具并发跟踪各自独立() {
    let mut proc = ArtifactProcessor::new(vec![test_rule()]);

    proc.process(&tool_start("call_A", "write_artifact_file"));
    proc.process(&tool_start("call_B", "write_artifact_file"));

    // 各发 19 次空 delta
    send_deltas(&mut proc, "call_A", "", 19);
    send_deltas(&mut proc, "call_B", "", 19);

    // 各发第 20 次带完整 JSON 的 delta
    let start_a = proc.process(&tool_delta(
        "call_A",
        r#"{"type":"class-plan","content":"A"}"#,
    ));
    let start_b = proc.process(&tool_delta(
        "call_B",
        r#"{"type":"class-plan","content":"B"}"#,
    ));
    assert_eq!(start_a.len(), 1, "call_A 应有 start 事件");
    assert_eq!(start_b.len(), 1, "call_B 应有 start 事件");

    // 各 ToolEnd
    let end_a = proc.process(&tool_end("call_A"));
    let end_b = proc.process(&tool_end("call_B"));
    assert_eq!(end_a.len(), 1, "call_A 应有 end 事件");
    assert_eq!(end_b.len(), 1, "call_B 应有 end 事件");

    // artifactId 应不同
    let payload_a = extract_custom(&end_a[0]).1;
    let payload_b = extract_custom(&end_b[0]).1;
    assert_ne!(
        payload_a["artifactId"],
        payload_b["artifactId"],
        "两次匹配的 artifactId 应不同"
    );
}

#[test]
fn stream_end也清空tracker() {
    let mut proc = ArtifactProcessor::new(vec![test_rule()]);
    proc.process(&tool_start("call_1", "write_artifact_file"));
    send_deltas(&mut proc, "call_1", r#"{"type":"x"}"#, 10);
    proc.process(&AgentStreamEvent::StreamEnd {
        stop_reason: "end_turn".into(),
    });
    let out = proc.process(&tool_end("call_1"));
    assert!(out.is_empty(), "StreamEnd 清空后 ToolEnd 不应产出");
}

#[test]
fn 无stream_field只输出start和end() {
    let rule = ArtifactRule {
        match_: MatchCondition {
            tool_name: "write_artifact_file".into(),
            args: serde_json::json!({"type": "plain"})
                .as_object()
                .unwrap()
                .clone(),
        },
        output: OutputConfig {
            event_prefix: "artifact-plain".into(),
            stream_field: None,
        },
    };
    let mut proc = ArtifactProcessor::new(vec![rule]);
    proc.process(&tool_start("call_1", "write_artifact_file"));
    send_deltas(&mut proc, "call_1", "", 19);
    let start_out = proc.process(&tool_delta(
        "call_1",
        r#"{"type":"plain","content":"no stream"}"#,
    ));
    assert_eq!(start_out.len(), 1, "应产出 start 事件");
    assert_eq!(extract_custom(&start_out[0]).0, "artifact-plain-start");

    // 后续 delta 不应有 content 事件
    let content_out = send_deltas(&mut proc, "call_1", "extra", 5);
    assert!(
        content_out.is_empty(),
        "无 stream_field 时不应产出 content 事件"
    );

    // ToolEnd → end 事件
    let end_events = proc.process(&tool_end("call_1"));
    assert_eq!(end_events.len(), 1);
    assert_eq!(extract_custom(&end_events[0]).0, "artifact-plain-end");
}

#[test]
fn 字段未闭合时保持pending等下一周期() {
    let mut proc = ArtifactProcessor::new(vec![test_rule()]);
    proc.process(&tool_start("call_1", "write_artifact_file"));
    // 19 次空 delta
    send_deltas(&mut proc, "call_1", "", 19);
    // 第 20 次 delta：type 字段值未闭合（截断）
    let out = proc.process(&tool_delta("call_1", r#"{"type":"class"#));
    assert!(out.is_empty(), "字段未闭合时不应触发 start");
    // 再发 19 次空 delta
    send_deltas(&mut proc, "call_1", "", 19);
    // 第 40 次 delta：补全 type 字段值
    let out = proc.process(&tool_delta("call_1", r#"-plan","content":"x"}"#));
    assert_eq!(out.len(), 1, "补全后阈值倍数到达应触发 start");
    assert_eq!(extract_custom(&out[0]).0, "artifact-class-plan-start");
}

#[test]
fn 流式content增量_active状态逐块输出() {
    // 验证核心场景：Active 状态下，content 字段未闭合时仍能提取增量
    let mut proc = ArtifactProcessor::new(vec![test_rule()]);
    proc.process(&tool_start("call_1", "write_artifact_file"));

    // 积累到阈值并匹配成功（type 字段已闭合）
    send_deltas(&mut proc, "call_1", "", 19);
    let start_out = proc.process(&tool_delta(
        "call_1",
        r#"{"type":"class-plan","content":""#,
    ));
    assert_eq!(start_out.len(), 1, "阈值到达且匹配应发 start");
    assert_eq!(extract_custom(&start_out[0]).0, "artifact-class-plan-start");

    // 后续 delta 逐步增长 content 字段（未闭合）
    let c1 = proc.process(&tool_delta("call_1", "<html>"));
    assert_eq!(c1.len(), 1, "content 增量应产出事件");
    let (t1, p1) = extract_custom(&c1[0]);
    assert_eq!(t1, "artifact-class-plan-content");
    assert_eq!(p1["delta"], "<html>");

    let c2 = proc.process(&tool_delta("call_1", "<body>"));
    assert_eq!(c2.len(), 1);
    let (_, p2) = extract_custom(&c2[0]);
    assert_eq!(p2["delta"], "<body>", "第二次增量应为 <body>");

    let c3 = proc.process(&tool_delta("call_1", "Hello"));
    assert_eq!(c3.len(), 1);
    let (_, p3) = extract_custom(&c3[0]);
    assert_eq!(p3["delta"], "Hello");

    // ToolEnd → end 事件
    let end_out = proc.process(&tool_end("call_1"));
    assert_eq!(end_out.len(), 1);
    assert_eq!(extract_custom(&end_out[0]).0, "artifact-class-plan-end");
}
