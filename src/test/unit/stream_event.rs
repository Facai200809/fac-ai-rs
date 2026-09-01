//! 流式事件类型测试——序列化 / 反序列化 / 信封包装。
//!
//! 测试重点：
//! - `#[serde(flatten)]` 生效：event 字段展开到 JSON 顶层
//! - `#[serde(tag = "type")]` + `rename_all` 生效：variant 名转为 snake_case
//! - `message_id` 在 start / delta / end 三阶段一致
//! - `meta` / `whole` 为 None 时序列化后不出现（`skip_serializing_if`）

use crate::agent::provider::StreamEventSink;
use crate::shared::schema::stream::{AgentStreamEvent, StreamEventEnvelope};

// ── 序列化结构验证 ──

#[test]
fn 文本增量_序列化为扁平json且type在顶层() {
    let event = AgentStreamEvent::TextDelta {
        message_id: "msg-001".to_string(),
        delta: "你好".to_string(),
    };

    let json = serde_json::to_value(&event).unwrap();
    // tag = "type"，variant 名 TextDelta → snake_case "text_delta"
    assert_eq!(json["type"], "text_delta");
    assert_eq!(json["message_id"], "msg-001");
    assert_eq!(json["delta"], "你好");
}

#[test]
fn 文本开始_meta为none时序列化后不出现() {
    let event = AgentStreamEvent::TextStart {
        message_id: "msg-001".to_string(),
        meta: None,
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "text_start");
    assert_eq!(json["message_id"], "msg-001");
    // meta 为 None → skip_serializing_if 生效
    assert!(json.get("meta").is_none());
}

#[test]
fn 文本开始_meta为some时序列化后保留() {
    let event = AgentStreamEvent::TextStart {
        message_id: "msg-001".to_string(),
        meta: Some(serde_json::json!({"type": "data", "filename": "test.csv"})),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "text_start");
    assert_eq!(json["meta"]["type"], "data");
    assert_eq!(json["meta"]["filename"], "test.csv");
}

#[test]
fn 文本结束_whole为some时序列化后保留() {
    let event = AgentStreamEvent::TextEnd {
        message_id: "msg-001".to_string(),
        whole: Some("完整文本".to_string()),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "text_end");
    assert_eq!(json["whole"], "完整文本");
}

#[test]
fn 文本结束_whole为none时序列化后不出现() {
    let event = AgentStreamEvent::TextEnd {
        message_id: "msg-001".to_string(),
        whole: None,
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "text_end");
    assert!(json.get("whole").is_none());
}

#[test]
fn 工具开始_message_id与tool_name完整序列化() {
    let event = AgentStreamEvent::ToolStart {
        message_id: "call_abc123".to_string(),
        tool_name: "write_file".to_string(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "tool_start");
    assert_eq!(json["message_id"], "call_abc123");
    assert_eq!(json["tool_name"], "write_file");
}

#[test]
fn 流开始_无message_id字段() {
    let event = AgentStreamEvent::StreamStart;

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "stream_start");
    // StreamStart 没有其他字段
    assert_eq!(json.as_object().unwrap().len(), 1);
}

#[test]
fn 流结束_携带stop_reason() {
    let event = AgentStreamEvent::StreamEnd {
        stop_reason: "end_turn".to_string(),
    };

    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["type"], "stream_end");
    assert_eq!(json["stop_reason"], "end_turn");
}

// ── 反序列化往返 ──

#[test]
fn 文本增量_反序列化往返一致() {
    let original = AgentStreamEvent::TextDelta {
        message_id: "msg-001".to_string(),
        delta: "内容片段".to_string(),
    };

    let json = serde_json::to_string(&original).unwrap();
    let parsed: AgentStreamEvent = serde_json::from_str(&json).unwrap();

    assert_eq!(original, parsed);
}

#[test]
fn 工具增量_反序列化往返一致() {
    let original = AgentStreamEvent::ToolDelta {
        message_id: "call_abc123".to_string(),
        delta: "{\"file\":".to_string(),
    };

    let json = serde_json::to_string(&original).unwrap();
    let parsed: AgentStreamEvent = serde_json::from_str(&json).unwrap();

    assert_eq!(original, parsed);
}

#[test]
fn 全部变体_反序列化往返一致() {
    let cases = vec![
        AgentStreamEvent::StreamStart,
        AgentStreamEvent::StreamEnd {
            stop_reason: "tool_use".to_string(),
        },
        AgentStreamEvent::StreamError {
            error: "超时".to_string(),
        },
        AgentStreamEvent::TextStart {
            message_id: "m1".to_string(),
            meta: None,
        },
        AgentStreamEvent::TextStart {
            message_id: "m1".to_string(),
            meta: Some(serde_json::json!({"k": "v"})),
        },
        AgentStreamEvent::TextDelta {
            message_id: "m1".to_string(),
            delta: "d".to_string(),
        },
        AgentStreamEvent::TextEnd {
            message_id: "m1".to_string(),
            whole: None,
        },
        AgentStreamEvent::TextEnd {
            message_id: "m1".to_string(),
            whole: Some("完整".to_string()),
        },
        AgentStreamEvent::ReasonStart {
            message_id: "m2".to_string(),
        },
        AgentStreamEvent::ReasonDelta {
            message_id: "m2".to_string(),
            delta: "思考".to_string(),
        },
        AgentStreamEvent::ReasonEnd {
            message_id: "m2".to_string(),
        },
        AgentStreamEvent::ToolStart {
            message_id: "call_1".to_string(),
            tool_name: "read_file".to_string(),
        },
        AgentStreamEvent::ToolDelta {
            message_id: "call_1".to_string(),
            delta: "{\"path\":".to_string(),
        },
        AgentStreamEvent::ToolEnd {
            message_id: "call_1".to_string(),
        },
    ];

    for original in cases {
        let json = serde_json::to_string(&original).unwrap();
        let parsed: AgentStreamEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(original, parsed, "往返不一致: {json}");
    }
}

// ── StreamEventEnvelope 测试 ──

#[test]
fn 信封flatten后event字段展开到顶层() {
    let event = AgentStreamEvent::TextDelta {
        message_id: "msg-001".to_string(),
        delta: "你好".to_string(),
    };
    let envelope = StreamEventEnvelope::new(event, 42, "session-uuid", 1, 0, 5);

    let json = serde_json::to_value(&envelope).unwrap();

    // event 字段已 flatten 到顶层
    assert_eq!(json["type"], "text_delta");
    assert_eq!(json["message_id"], "msg-001");
    assert_eq!(json["delta"], "你好");

    // 传输元信息
    assert_eq!(json["conversation_id"], "42");
    assert_eq!(json["session_id"], "session-uuid");
    assert_eq!(json["turn"], 0);
    assert_eq!(json["sequence"], 5);
    assert!(json["timestamp"].as_i64().is_some());

    // 不应出现嵌套的 "event" 字段
    assert!(json.get("event").is_none());
}

#[test]
fn 信封_自动填充时间戳() {
    let event = AgentStreamEvent::StreamStart;
    let before = chrono::Utc::now().timestamp_millis();
    let envelope = StreamEventEnvelope::new(event, 1, "s", 0, 0, 0);
    let after = chrono::Utc::now().timestamp_millis();

    assert!(
        envelope.timestamp >= before && envelope.timestamp <= after,
        "timestamp {} 应在 [{before}, {after}] 区间内",
        envelope.timestamp
    );
}

#[test]
fn 信封_反序列化后可按type字段路由() {
    let envelope = StreamEventEnvelope::new(
        AgentStreamEvent::ToolStart {
            message_id: "call_x".to_string(),
            tool_name: "finish".to_string(),
        },
        99,
        "session-y",
        2,
        3,
        12,
    );

    let json = serde_json::to_string(&envelope).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();

    // gateway 消费端按 type 字段路由
    assert_eq!(parsed["type"], "tool_start");
    assert_eq!(parsed["message_id"], "call_x");
    assert_eq!(parsed["tool_name"], "finish");
    assert_eq!(parsed["conversation_id"], "99");
    assert_eq!(parsed["sequence"], 12);
}

// ── message_id 生命周期关联验证 ──

#[test]
fn 同组文本事件_三条消息共享相同message_id() {
    let mid = "msg-001";

    let start = AgentStreamEvent::TextStart {
        message_id: mid.to_string(),
        meta: None,
    };
    let delta = AgentStreamEvent::TextDelta {
        message_id: mid.to_string(),
        delta: "片段".to_string(),
    };
    let end = AgentStreamEvent::TextEnd {
        message_id: mid.to_string(),
        whole: Some("片段".to_string()),
    };

    // 序列化后三条消息的 message_id 一致——前端可据此关联生命周期
    for event in [start, delta, end] {
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["message_id"], mid, "message_id 不一致");
    }
}

// ════════════════════════════════════════════════════════════════
// ADR-006：envelope batch 坐标 + set_coord 更新
// ════════════════════════════════════════════════════════════════

#[test]
fn 信封_携带batch与turn坐标() {
    let envelope = StreamEventEnvelope::new(
        AgentStreamEvent::StreamStart,
        42,
        "session-uuid",
        2,
        3,
        5,
    );
    assert_eq!(envelope.batch, 2);
    assert_eq!(envelope.turn, 3);

    let json = serde_json::to_value(&envelope).unwrap();
    assert_eq!(json["batch"], 2, "JSON 应含 batch 字段");
    assert_eq!(json["turn"], 3);
}

/// 测试用 sink——模拟 RedisStreamSink 的坐标存储 + envelope 构造（纯内存验证）
struct RecordingSink {
    batch: std::sync::atomic::AtomicUsize,
    turn: std::sync::atomic::AtomicUsize,
    envelopes: std::sync::Mutex<Vec<StreamEventEnvelope>>,
}

impl RecordingSink {
    fn new() -> Self {
        Self {
            batch: std::sync::atomic::AtomicUsize::new(0),
            turn: std::sync::atomic::AtomicUsize::new(0),
            envelopes: std::sync::Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl crate::agent::provider::StreamEventSink for RecordingSink {
    async fn emit(&self, event: AgentStreamEvent) -> anyhow::Result<()> {
        let batch = self.batch.load(std::sync::atomic::Ordering::Relaxed);
        let turn = self.turn.load(std::sync::atomic::Ordering::Relaxed);
        self.envelopes.lock().unwrap().push(StreamEventEnvelope::new(
            event,
            42,
            "session-uuid",
            batch,
            turn,
            0,
        ));
        Ok(())
    }

    fn set_coord(&self, batch: usize, turn: usize) {
        self.batch
            .store(batch, std::sync::atomic::Ordering::Relaxed);
        self.turn
            .store(turn, std::sync::atomic::Ordering::Relaxed);
    }
}

#[tokio::test]
async fn set_coord_更新坐标后emit携带新坐标() {
    let sink = RecordingSink::new();
    sink.set_coord(2, 5);
    sink.emit(AgentStreamEvent::StreamStart).await.unwrap();

    let env = &sink.envelopes.lock().unwrap()[0];
    assert_eq!(env.batch, 2, "set_coord 后 emit 应携带新 batch");
    assert_eq!(env.turn, 5, "set_coord 后 emit 应携带新 turn");
}
