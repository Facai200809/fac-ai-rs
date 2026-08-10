//! AG-UI wire 端到端验证测试。
//!
//! 验证 RedisStreamSink 发布到真实 redis pub/sub 通道的载荷为 AG-UI 事件 JSON
//! （ADR-007 wire 契约）。依赖活体 Redis，默认 `#[ignore]`。
//!
//! 运行方式：
//! ```bash
//! cargo test --lib -- agui_wire --ignored --nocapture
//! ```

use futures::StreamExt;

use crate::agent::provider::{RedisStreamSink, StreamEventSink};
use crate::shared::config::loader::RedisConfig;
use crate::shared::redis::{connector, publisher};
use crate::shared::schema::stream::AgentStreamEvent;

/// 本机 docker 容器 `redis-mas`（端口 26789）的认证配置。
///
/// 密码从环境变量 `FAC_REDIS_PASSWORD` 读取（避免明文入仓库），
/// 运行前先 `export FAC_REDIS_PASSWORD=...`（容器密码见 `docker inspect redis-mas`）。
fn redis_config() -> RedisConfig {
    RedisConfig {
        host: "localhost".into(),
        port: 26789,
        password: std::env::var("FAC_REDIS_PASSWORD").unwrap_or_default(),
        db: 0,
    }
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn agui_wire_通道载荷为ag_ui事件json() {
    let redis = redis_config();
    let pool = connector::create_pool(&redis).expect("创建连接池失败");
    let conversation_id: i64 = 424242;
    let channel = publisher::stream_channel(conversation_id);

    // 1. 先订阅通道（redis pub/sub 无缓冲，必须已订阅再发布）
    let client = redis::Client::open(redis.url()).expect("redis client 创建失败");
    let mut pubsub = client.get_async_pubsub().await.expect("pubsub 创建失败");
    pubsub.subscribe(&channel).await.expect("订阅失败");

    // 2. 经 sink 发布一轮完整推理事件序列
    let sink = RedisStreamSink::new(pool, conversation_id, "session-verify".into());
    sink.set_coord(1, 0);
    let events = [
        AgentStreamEvent::StreamStart,
        AgentStreamEvent::TextStart {
            message_id: "m1".into(),
            meta: None,
        },
        AgentStreamEvent::TextDelta {
            message_id: "m1".into(),
            delta: "你好".into(),
        },
        AgentStreamEvent::TextEnd {
            message_id: "m1".into(),
            whole: Some("你好".into()),
        },
        AgentStreamEvent::StreamEnd {
            stop_reason: "end_turn".into(),
        },
    ];
    for event in events {
        sink.emit(event).await.expect("emit 发布失败");
    }

    // 3. 收集通道上的全部载荷
    let mut stream = pubsub.on_message();
    let mut payloads: Vec<serde_json::Value> = vec![];
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while payloads.len() < 5 && tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(
            std::time::Duration::from_millis(500),
            stream.next(),
        )
        .await
        {
            Ok(Some(msg)) => {
                let raw: String = msg.get_payload().expect("载荷读取失败");
                payloads.push(serde_json::from_str(&raw).expect("载荷应为合法 JSON"));
            }
            _ => break,
        }
    }

    // 4. 断言：AG-UI 事件序列 + camelCase 字段 + 扩展字段
    assert_eq!(payloads.len(), 5, "应收到 5 条载荷，实际 {}", payloads.len());
    assert_eq!(payloads[0]["type"], "RUN_STARTED");
    assert_eq!(payloads[0]["threadId"], "424242");
    assert!(payloads[0]["runId"]
        .as_str()
        .expect("runId 应为字符串")
        .starts_with("run_"));
    assert!(payloads[0].get("parentRunId").is_none(), "首轮无血缘");

    assert_eq!(payloads[1]["type"], "TEXT_MESSAGE_START");
    assert_eq!(payloads[1]["messageId"], "m1");
    assert_eq!(payloads[1]["role"], "assistant");

    assert_eq!(payloads[2]["type"], "TEXT_MESSAGE_CONTENT");
    assert_eq!(payloads[2]["delta"], "你好");

    assert_eq!(payloads[3]["type"], "TEXT_MESSAGE_END");
    assert_eq!(payloads[3]["messageId"], "m1");

    assert_eq!(payloads[4]["type"], "RUN_FINISHED");
    assert_eq!(payloads[4]["outcome"], serde_json::json!({ "type": "success" }));
    assert_eq!(payloads[4]["stopReason"], "end_turn");

    // 扩展字段：sequence 全局递增、sessionId / turn 随事件携带
    for (i, payload) in payloads.iter().enumerate() {
        assert_eq!(payload["sequence"], i as u64, "sequence 应全局递增");
        assert_eq!(payload["sessionId"], "session-verify");
        assert_eq!(payload["turn"], 0);
    }
}
