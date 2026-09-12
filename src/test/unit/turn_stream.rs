//! turn_stream 单 turn 事件流原语测试（ADR-049）。
//!
//! - 纯逻辑部分（key 命名）可完整单测；
//! - 需活体 Redis 的往返操作（xadd/xrange/del/exists/run_meta）默认 `#[ignore]`，
//!   运行方式：`cargo test --lib -- turn_stream --ignored --nocapture`。

use crate::shared::config::loader::AppConfig;
use crate::shared::redis::connector;
use crate::shared::redis::turn_stream;

/// 从 `src/shared/config/config.toml` 加载完整配置（沿用现有集成测试模板）。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

#[test]
fn turn_stream_key_复用既有channel命名() {
    // 复用 publisher::stream_channel 命名，改造成本最低（ADr-049 关键约束）
    let key = turn_stream::turn_stream_key(42);
    assert_eq!(key, "agent:stream:42");
}

#[test]
fn run_meta_key_前缀正确() {
    let key = turn_stream::run_meta_key(42);
    assert_eq!(key, "agent:runmeta:42");
}

#[test]
fn turn_stream_key_与run_meta_key_不冲突() {
    // 两个 key 命名空间隔离，不会覆盖
    assert_ne!(
        turn_stream::turn_stream_key(42),
        turn_stream::run_meta_key(42)
    );
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn xadd_xrange_roundtrip() {
    let pool = connector::create_pool(&load_config().redis).expect("创建连接池失败");
    let conversation_id = 181_000_000_000_000_001_i64; // 隔离测试数据

    // 清理残留后 XADD 两条
    turn_stream::del(&pool, conversation_id).await.expect("清理失败");
    turn_stream::xadd(&pool, conversation_id, r#"{"type":"RUN_STARTED"}"#).await.expect("xadd 1 失败");
    turn_stream::xadd(&pool, conversation_id, r#"{"type":"TEXT_MESSAGE_CONTENT"}"#).await.expect("xadd 2 失败");

    // xrange_all 按序取回且载荷一致
    let entries = turn_stream::xrange_all(&pool, conversation_id)
        .await
        .expect("xrange 失败");
    assert_eq!(entries.len(), 2, "应取回两条事件");
    assert!(entries[0].event_json.contains("RUN_STARTED"));
    assert!(entries[1].event_json.contains("TEXT_MESSAGE_CONTENT"));

    // 清理
    turn_stream::del(&pool, conversation_id).await.expect("清理失败");
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn exists_del_lifecycle() {
    let pool = connector::create_pool(&load_config().redis).expect("创建连接池失败");
    let conversation_id = 181_000_000_000_000_002_i64;

    turn_stream::del(&pool, conversation_id).await.expect("清理失败");
    assert!(
        !turn_stream::exists(&pool, conversation_id).await.expect("exists 失败"),
        "del 后 key 应不存在"
    );

    turn_stream::xadd(&pool, conversation_id, r#"{"type":"RUN_STARTED"}"#).await.expect("xadd 失败");
    assert!(
        turn_stream::exists(&pool, conversation_id).await.expect("exists 失败"),
        "xadd 后 key 应存在"
    );

    turn_stream::del(&pool, conversation_id).await.expect("del 失败");
    assert!(
        !turn_stream::exists(&pool, conversation_id).await.expect("exists 失败"),
        "再次 del 后应不存在"
    );
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn run_meta_set_get_del() {
    let pool = connector::create_pool(&load_config().redis).expect("创建连接池失败");
    let conversation_id = 181_000_000_000_000_003_i64;

    turn_stream::del_run_meta(&pool, conversation_id).await.expect("清理失败");
    assert!(
        turn_stream::get_run_meta(&pool, conversation_id).await.expect("get 失败").is_none(),
        "未写 run_meta 时应为 None"
    );

    let meta = turn_stream::RunMeta { run_id: "run_test_abc".into() };
    turn_stream::set_run_meta(&pool, conversation_id, &meta).await.expect("set 失败");
    let got = turn_stream::get_run_meta(&pool, conversation_id).await.expect("get 失败");
    assert_eq!(got.unwrap().run_id, "run_test_abc");

    turn_stream::del_run_meta(&pool, conversation_id).await.expect("del 失败");
    assert!(
        turn_stream::get_run_meta(&pool, conversation_id).await.expect("get 失败").is_none(),
        "del 后应为 None"
    );
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn xread_block_从游标后读实时增量() {
    let pool = connector::create_pool(&load_config().redis).expect("创建连接池失败");
    let conversation_id = 181_000_000_000_000_004_i64;
    turn_stream::del(&pool, conversation_id).await.expect("清理失败");

    // XADD 两条（A、B），经 xrange 取其 ID 作为真实游标（实时路径从重放末条 id 起读）
    turn_stream::xadd(&pool, conversation_id, r#"{"type":"TEXT_MESSAGE_START"}"#).await.expect("xadd A 失败");
    turn_stream::xadd(&pool, conversation_id, r#"{"type":"TEXT_MESSAGE_CONTENT"}"#).await.expect("xadd B 失败");
    let entries = turn_stream::xrange_all(&pool, conversation_id).await.expect("xrange 失败");
    assert_eq!(entries.len(), 2);
    let id_a = &entries[0].id;

    // 从 A 之后读 → 应读到 B（实时/补发衔接不重不漏）；数据即时要读，block 用安全短值
    let got = turn_stream::xread_block(&pool, conversation_id, id_a, 300)
        .await
        .expect("xread_block 失败")
        .expect("应读到 B");
    assert!(got.event_json.contains("TEXT_MESSAGE_CONTENT"));

    // 游标推进到 B 之后 → 无新事件时短阻塞超时应返回 None
    let none = turn_stream::xread_block(&pool, conversation_id, &got.id, 300)
        .await
        .expect("xread_block 失败");
    assert!(none.is_none(), "游标推进后无新事件应为 None");

    turn_stream::del(&pool, conversation_id).await.expect("清理失败");
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn xread_from_dollar_订阅后追加事件能读到() {
    // 复现"非运行态先建 SSE、随后 run 启动产事件"的常态链路：
    // 空流（新会话）从 "$" 起 XREAD（仅订阅之后新增）→ 阻塞等新事件 → XADD 后应读到。
    let pool = connector::create_pool(&load_config().redis).expect("创建连接池失败");
    let conversation_id = 181_000_000_000_000_005_i64;
    turn_stream::del(&pool, conversation_id).await.expect("清理失败");

    let pool2 = pool.clone();
    let cv2 = conversation_id;
    let reader = tokio::spawn(async move {
        turn_stream::xread_block(&pool2, cv2, "$", 400).await
    });

    // 让 reader 先进入阻塞，再追加事件
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    turn_stream::xadd(&pool, conversation_id, r#"{"type":"RUN_STARTED"}"#).await.expect("xadd 失败");

    let got = reader
        .await
        .expect("reader 任务结束")
        .expect("xread_block 失败")
        .expect("应从 $ 读到订阅后追加的事件");
    assert!(got.event_json.contains("RUN_STARTED"));

    turn_stream::del(&pool, conversation_id).await.expect("清理失败");
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn xread_空闲流短阻塞返回None不报伪超时() {
    // 回归：SSE 空闲时 XREAD BLOCK 会真阻塞到 block_ms。若 block_ms 超过 redis-rs async
    // 默认 `response_timeout`(500ms)，客户端会提前掐断读并抛 "timed out: timed out"。
    // 此处用生产轮询值 300ms（< 500ms）在空流上验证：应返回 Ok(None) 而非超时错误。
    let pool = connector::create_pool(&load_config().redis).expect("创建连接池失败");
    let conversation_id = 181_000_000_000_000_006_i64;
    turn_stream::del(&pool, conversation_id).await.expect("清理失败");

    let r = turn_stream::xread_block(&pool, conversation_id, "$", 300).await;
    assert!(
        r.is_ok(),
        "空闲流短阻塞不应报超时（若 Err=timed out，多为 block_ms 越过 redis-rs 500ms response_timeout）：{r:?}"
    );
    assert!(r.unwrap().is_none(), "空流应 Ok(None)");

    turn_stream::del(&pool, conversation_id).await.expect("清理失败");
}