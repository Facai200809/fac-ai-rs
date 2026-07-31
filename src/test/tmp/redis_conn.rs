//! Redis 连接验证测试。
//!
//! 依赖活体 Redis，默认 `#[ignore]`。
//!
//! 运行方式：
//! ```bash
//! cargo test --features gateway --lib -- redis_conn --ignored --nocapture
//! ```

use redis::AsyncCommands;

use crate::shared::config::loader::AppConfig;
use crate::shared::redis::connector;

/// 从 `src/shared/config/config.toml` 加载完整配置。
fn load_config() -> AppConfig {
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    AppConfig::from_file(&path).expect("加载 config.toml 失败")
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn redis连接ping成功() {
    let cfg = load_config();
    let pool = connector::create_pool(&cfg.redis).expect("创建连接池失败");

    let mut conn = pool.get().await.expect("获取连接失败");
    let pong: String = redis::cmd("PING")
        .query_async(&mut conn)
        .await
        .expect("PING 执行失败");
    assert_eq!(pong, "PONG");
}

#[tokio::test]
#[ignore = "需要活体 Redis，手动运行"]
async fn redis读写操作成功() {
    let cfg = load_config();
    let pool = connector::create_pool(&cfg.redis).expect("创建连接池失败");

    let mut conn = pool.get().await.expect("获取连接失败");

    // SET → GET 往返验证
    let key = "mas:test:conn_verify";
    let _: () = conn
        .set(key, "hello")
        .await
        .expect("SET 执行失败");

    let val: String = conn.get(key).await.expect("GET 执行失败");
    assert_eq!(val, "hello");

    // 清理测试数据
    let _: () = conn.del(key).await.expect("DEL 执行失败");
}
