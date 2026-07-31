//! `shared/config` 模块单元测试。
//!
//! 当前聚焦 [`AppConfig::collect_errors`] 的语义校验：合法配置通过、字符串空值收集、
//! 数值零值收集、豁免字段（`redis.db` / `redis.password` / `database.password`）
//! 正确跳过、以及嵌套对象字段路径拼接（含 serde rename 后的 kebab-case 路径）。

use crate::shared::config::loader::{
    AgentConfig, AppConfig, DatabaseConfig, GatewayConfig, LlmConfig, RedisConfig, WorkerConfig,
};

/// 构造一份各字段均合法的基准配置，供各测试在其基础上篡改单个字段。
///
/// 注意 `redis.password`（空）与 `redis.db`（0）本就属于豁免字段，
/// 这里取“空 / 零”值仍视为合法配置。
fn valid_config() -> AppConfig {
    AppConfig {
        gateway: GatewayConfig {
            host: "0.0.0.0".into(),
            port: 8080,
        },
        agent: AgentConfig {
            mcp_enable: true,
            skill_enable: true,
            a2a_enable: true,
            llm: LlmConfig {
                base_url: "http://localhost:11434".into(),
                provider: "openai".into(),
                api_key: "sk-xxx".into(),
                model: "gpt-4".into(),
            },
        },
        worker: WorkerConfig {
            max_concurrency: 10,
        },
        database: DatabaseConfig {
            driver: "postgres".into(),
            host: "localhost".into(),
            port: 5432,
            username: "postgres".into(),
            password: "postgres".into(),
            db: "mas".into(),
            max_connections: 10,
        },
        redis: RedisConfig {
            host: "localhost".into(),
            port: 6379,
            password: String::new(), // 豁免：允许空
            db: 0,                   // 豁免：允许 0
        },
    }
}

#[test]
fn 合法配置通过校验() {
    assert!(valid_config().collect_errors().is_empty());
}

#[test]
fn 字符串字段为空时收集错误() {
    let mut cfg = valid_config();
    cfg.gateway.host = String::new();
    assert_eq!(cfg.collect_errors(), vec!["gateway.host 不能为空"]);
}

#[test]
fn 仅含空白字符的字符串视为空() {
    let mut cfg = valid_config();
    cfg.gateway.host = "   ".into();
    assert_eq!(cfg.collect_errors(), vec!["gateway.host 不能为空"]);
}

#[test]
fn 数值字段为零时收集错误() {
    let mut cfg = valid_config();
    cfg.gateway.port = 0;
    assert_eq!(cfg.collect_errors(), vec!["gateway.port 必须大于 0"]);
}

#[test]
fn 豁免字段_redis_db为零不报错() {
    let mut cfg = valid_config();
    cfg.redis.db = 0; // valid_config 中本就为 0，此处显式强调
    assert!(cfg.collect_errors().is_empty());
}

#[test]
fn 豁免字段_redis_password为空不报错() {
    let mut cfg = valid_config();
    cfg.redis.password = String::new();
    assert!(cfg.collect_errors().is_empty());
}

#[test]
fn 豁免字段_database_password为空不报错() {
    let mut cfg = valid_config();
    cfg.database.password = String::new();
    assert!(cfg.collect_errors().is_empty());
}

#[test]
fn 嵌套路径拼接_含serde_rename的kebab_case() {
    // base_url 经 #[serde(rename = "base-url")] 序列化，路径应为 agent.llm.base-url，
    // 同时验证“嵌套对象下钻”与“rename 后的 kebab-case 拼接”两件事。
    let mut cfg = valid_config();
    cfg.agent.llm.base_url = String::new();
    assert_eq!(
        cfg.collect_errors(),
        vec!["agent.llm.base-url 不能为空"]
    );

    // api-key 同理，且验证空白字符串经 trim() 后判空
    let mut cfg = valid_config();
    cfg.agent.llm.api_key = " ".into();
    assert_eq!(
        cfg.collect_errors(),
        vec!["agent.llm.api-key 不能为空"]
    );
}

#[test]
fn 嵌套路径拼接_worker_max_concurrency() {
    let mut cfg = valid_config();
    cfg.worker.max_concurrency = 0;
    assert_eq!(
        cfg.collect_errors(),
        vec!["worker.max-concurrency 必须大于 0"]
    );
}

#[test]
fn 嵌套路径拼接_database_max_connections() {
    let mut cfg = valid_config();
    cfg.database.max_connections = 0;
    assert_eq!(
        cfg.collect_errors(),
        vec!["database.max-connections 必须大于 0"]
    );
}

#[test]
fn 多个错误同时收集() {
    let mut cfg = valid_config();
    cfg.gateway.host = String::new();
    cfg.gateway.port = 0;
    cfg.database.driver = String::new();
    cfg.database.max_connections = 0;

    let errors = cfg.collect_errors();
    assert!(errors.contains(&"gateway.host 不能为空".to_string()));
    assert!(errors.contains(&"gateway.port 必须大于 0".to_string()));
    assert!(errors.contains(&"database.driver 不能为空".to_string()));
    assert!(errors.contains(&"database.max-connections 必须大于 0".to_string()));
    assert_eq!(errors.len(), 4);
}
