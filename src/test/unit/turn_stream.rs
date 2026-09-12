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
async fn xread_从游标后读实时增量() {
    let pool = connector::create_pool(&load_config().redis).expect("创建连接池失败");
    let conversation_id = 181_000_000_000_000_004_i64;
    turn_stream::del(&pool, conversation_id).await.expect("清理失败");

    // XADD 两条（A、B），经 xrange 取其 ID 作为真实游标（实时路径从重放末条 id 起读）
    turn_stream::xadd(&pool, conversation_id, r#"{"type":"TEXT_MESSAGE_START"}"#).await.expect("xadd A 失败");
    turn_stream::xadd(&pool, conversation_id, r#"{"type":"TEXT_MESSAGE_CONTENT"}"#).await.expect("xadd B 失败");
    let entries = turn_stream::xrange_all(&pool, conversation_id).await.expect("xrange 失败");
    assert_eq!(entries.len(), 2);
    let id_a = &entries[0].id;

    // 从 A 之后读 → 应读到 B（实时/补发衔接不重不漏；非阻塞 XREAD，见 ADR-049）
    let got = turn_stream::xread(&pool, conversation_id, id_a, 10)
        .await
        .expect("xread 失败");
    assert_eq!(got.len(), 1, "应读到 B");
    assert!(got[0].event_json.contains("TEXT_MESSAGE_CONTENT"));

    // 游标推进到 B 之后 → 无新事件时应返回空列表
    let none = turn_stream::xread(&pool, conversation_id, &got[0].id, 10)
        .await
        .expect("xread 失败");
    assert!(none.is_empty(), "游标推进后无新事件应为空");

    turn_stream::del(&pool, conversation_id).await.expect("清理失败");
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn xread_from_dollar_订阅后追加事件能读到() {
    // 复现"非运行态先建 SSE、随后 run 启动产事件"的常态链路：
    // 空流（新会话）从 "$" 起 XREAD（仅订阅之后新增）→ 先读为空 → 追加事件后再读应读到。
    let pool = connector::create_pool(&load_config().redis).expect("创建连接池失败");
    let conversation_id = 181_000_000_000_000_005_i64;
    turn_stream::del(&pool, conversation_id).await.expect("清理失败");

    // 空流从 "$" 读 → 立即空（非阻塞，见 ADR-049）
    assert!(
        turn_stream::xread(&pool, conversation_id, "$", 10)
            .await
            .expect("空流 xread 失败")
            .is_empty(),
        "空流从 $ 应读到空"
    );

    // 追加事件后再从 "$" 读 → 应读到订阅之后新增的事件
    turn_stream::xadd(&pool, conversation_id, r#"{"type":"RUN_STARTED"}"#).await.expect("xadd 失败");
    let got = turn_stream::xread(&pool, conversation_id, "$", 10)
        .await
        .expect("xread 失败");
    assert_eq!(got.len(), 1, "应从 $ 读到订阅后追加的事件");
    assert!(got[0].event_json.contains("RUN_STARTED"));

    turn_stream::del(&pool, conversation_id).await.expect("清理失败");
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn xread_空流非阻塞返回空不报错() {
    // 回归：SSE 空闲时非阻塞 XREAD 秒回空，不占连接、不会像阻塞版本因 block_ms 越过 redis-rs
    // 默认 `response_timeout`(500ms) 被提前掐断而抛 "timed out: timed out"——空流应 Ok(空)。
    let pool = connector::create_pool(&load_config().redis).expect("创建连接池失败");
    let conversation_id = 181_000_000_000_000_006_i64;
    turn_stream::del(&pool, conversation_id).await.expect("清理失败");

    let r = turn_stream::xread(&pool, conversation_id, "$", 10).await;
    assert!(r.is_ok(), "空流非阻塞 xread 不应报错（不得出现 timed out）：{r:?}");
    assert!(r.unwrap().is_empty(), "空流应 Ok(空)");

    turn_stream::del(&pool, conversation_id).await.expect("清理失败");
}