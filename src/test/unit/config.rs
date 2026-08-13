//! `shared/config` 模块单元测试。
//!
//! 覆盖两块功能：
//! 1. [`AppConfig::collect_errors`] 的语义校验：合法配置通过、字符串空值收集、
//!    数值零值收集、豁免字段正确跳过、嵌套对象字段路径拼接（含 serde rename）。
//! 2. `DatabaseConfig::url()` / `RedisConfig::url()` 的 percent-encoding：密码中
//!    `#`、`@`、`/`、`:` 等特殊字符被正确编码，不会破坏 URL 结构。

use crate::shared::config::loader::{
    AgentConfig, AppConfig, DatabaseConfig, GatewayConfig, LlmConfig, RedisConfig, SystemConfig,
    WorkerConfig,
};

/// 构造一份各字段均合法的基准配置，供各测试在其基础上篡改单个字段。
///
/// 注意 `redis.password`（空）与 `redis.db`（0）本就属于豁免字段，
/// 这里取“空 / 零”值仍视为合法配置。
fn valid_config() -> AppConfig {
    AppConfig {
        system: SystemConfig {
            log_level: "info".into(),
            snowflake_machine_id: 1,
            snowflake_node_id: 1,
            mode: "dev".into(),
        },
        gateway: GatewayConfig {
            host: "0.0.0.0".into(),
            port: 8080,
            jwt_secret: "test-secret".into(),
            jwt_exp_hours: 24,
        },
        agent: AgentConfig {
            mcp_enable: true,
            skill_enable: true,
            skill_remote_enabled: false,
            skill_max_catalog: 50,
            skill_trust_workspace: false,
            mcp_max_servers: 10,
            mcp_secret_key: None,
            a2a_enable: true,
            workspace: "./workspace".into(),
            deno_path: "deno".into(),
            max_turns: 50,
            max_cost_usd: 5.0,
            tool_timeout_secs: 30,
            compaction_threshold: 400_000,
            max_warm_records: 10,
            tool_output_max_bytes: 51200,
            searxng_url: None,
            llm: LlmConfig {
                base_url: "http://localhost:11434".into(),
                provider: "openai".into(),
                api_key: "sk-xxx".into(),
                model: "gpt-4".into(),
            },
        },
        worker: WorkerConfig {
            max_concurrency: 10,
            poll_interval: 2,
        },
        database: DatabaseConfig {
            driver: "postgres".into(),
            host: "localhost".into(),
            port: 5432,
            username: "postgres".into(),
            password: "postgres".into(),
            db: "facai".into(),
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

// ────────────────────────────────────────────────────────────────────
// system.mode 枚举校验测试
// ────────────────────────────────────────────────────────────────────

#[test]
fn system_mode_dev合法() {
    let mut cfg = valid_config();
    cfg.system.mode = "dev".into();
    assert!(cfg.collect_errors().is_empty());
}

#[test]
fn system_mode_product合法() {
    let mut cfg = valid_config();
    cfg.system.mode = "product".into();
    assert!(cfg.collect_errors().is_empty());
}

#[test]
fn system_mode_非法值时收集错误() {
    let mut cfg = valid_config();
    cfg.system.mode = "staging".into();
    assert_eq!(
        cfg.collect_errors(),
        vec!["system.mode 只允许 dev 或 product，当前为 staging"]
    );
}

#[test]
fn system_mode_空值由通用校验收集() {
    // 空值走通用非空校验路径，不重复触发枚举校验
    let mut cfg = valid_config();
    cfg.system.mode = String::new();
    assert_eq!(
        cfg.collect_errors(),
        vec!["system.mode 不能为空"]
    );
}

// ────────────────────────────────────────────────────────────────────
// url() percent-encoding 测试
// ────────────────────────────────────────────────────────────────────

/// 构造一个用于 url() 测试的 DatabaseConfig，密码含多种 URL 特殊字符。
fn db_config_with_special_chars() -> DatabaseConfig {
    DatabaseConfig {
        driver: "postgres".into(),
        host: "db.example.com".into(),
        port: 5432,
        username: "mas".into(),
        password: "Fa^Cai!0316#Mas.".into(), // 含 ^ ! # . 四种特殊字符
        db: "facai".into(),
        max_connections: 10,
    }
}

#[test]
fn database_url_密码特殊字符被编码() {
    let cfg = db_config_with_special_chars();
    let url = cfg.url();

    // 核心断言：密码中的 # 不能以明文出现在 URL 中（否则被当成 fragment 分隔符）
    assert!(!url.contains('#'), "URL 中不应出现未编码的 #：{url}");
    // 其他 URI 保留字符同样不应以明文出现在密码段
    assert!(
        url.contains("Fa%5ECai%210316%23Mas"),
        "密码未被正确 percent-encode：{url}"
    );

    // 验证 host / port / db 不受编码影响
    assert!(url.contains("db.example.com:5432/facai"));
    assert!(url.starts_with("postgres://"));
}

#[test]
fn database_url_at符号被编码不与host分隔符混淆() {
    let cfg = DatabaseConfig {
        driver: "postgres".into(),
        host: "localhost".into(),
        port: 5432,
        username: "user".into(),
        password: "p@ss".into(),
        db: "db".into(),
        max_connections: 5,
    };
    let url = cfg.url();

    // @ 必须编码为 %40，否则 URL 解析器会把密码和 host 的分界搞乱
    assert!(url.contains("user:p%40ss@localhost"), "@ 未正确编码：{url}");
}

#[test]
fn database_url_mysql_driver前缀() {
    let mut cfg = db_config_with_special_chars();
    cfg.driver = "mysql".into();
    let url = cfg.url();
    assert!(url.starts_with("mysql://"));
    assert!(url.contains("db.example.com:5432/facai"));
}

#[test]
fn redis_url_密码特殊字符被编码() {
    let cfg = RedisConfig {
        host: "124.222.38.109".into(),
        port: 26789,
        password: "Fa^Redis!0316#Mas.".into(),
        db: 0,
    };
    let url = cfg.url();

    assert!(!url.contains('#'), "URL 中不应出现未编码的 #：{url}");
    assert!(
        url.contains("Fa%5ERedis%210316%23Mas"),
        "密码未被正确 percent-encode：{url}"
    );
    assert!(url.contains("124.222.38.109:26789/0"));
    assert!(url.starts_with("redis://"));
}

#[test]
fn redis_url_空密码时不包含密码段() {
    let cfg = RedisConfig {
        host: "localhost".into(),
        port: 6379,
        password: String::new(),
        db: 0,
    };
    let url = cfg.url();

    // 空密码时应直接 redis://host:port/db，不出现 :@
    assert_eq!(url, "redis://localhost:6379/0");
}

// ────────────────────────────────────────────────────────────────────
// plan 03：上下文管理三字段（kebab-case 映射 + 0 值校验）
// ────────────────────────────────────────────────────────────────────

#[test]
fn toml解析_含三个新字段_kebab_case映射正确() {
    let toml_str = r#"
[system]
log-level = "info"
snowflake-machine-id = 1
snowflake-node-id = 1
mode = "dev"

[gateway]
host = "0.0.0.0"
port = 8080
jwt-secret = "s"
jwt-exp-hours = 24

[agent]
mcp-enable = true
skill-enable = true
a2a-enable = true
workspace = "./workspace"
deno-path = "deno"
max-turns = 50
max-cost-usd = 5.0
tool-timeout-secs = 30
compaction-threshold = 400000
max-warm-records = 10
tool-output-max-bytes = 51200

[agent.llm]
base-url = "http://localhost:11434"
provider = "openai"
api-key = "sk"
model = "gpt-4"

[worker]
max-concurrency = 10

[database]
driver = "postgres"
host = "localhost"
port = 5432
username = "postgres"
password = "postgres"
db = "facai"
max-connections = 10

[redis]
host = "localhost"
port = 6379
password = ""
db = 0
"#;
    let cfg = crate::shared::config::loader::AppConfig::from_toml_str(toml_str).unwrap();
    assert_eq!(cfg.agent.compaction_threshold, 400_000);
    assert_eq!(cfg.agent.max_warm_records, 10);
    assert_eq!(cfg.agent.tool_output_max_bytes, 51200);
    assert!(cfg.collect_errors().is_empty());
}

#[test]
fn 三个新字段为零时收集错误() {
    let mut cfg = valid_config();
    cfg.agent.compaction_threshold = 0;
    assert_eq!(
        cfg.collect_errors(),
        vec!["agent.compaction-threshold 必须大于 0"]
    );

    let mut cfg = valid_config();
    cfg.agent.max_warm_records = 0;
    assert_eq!(
        cfg.collect_errors(),
        vec!["agent.max-warm-records 必须大于 0"]
    );

    let mut cfg = valid_config();
    cfg.agent.tool_output_max_bytes = 0;
    assert_eq!(
        cfg.collect_errors(),
        vec!["agent.tool-output-max-bytes 必须大于 0"]
    );
}

// ────────────────────────────────────────────────────────────────────
// plan 08：skill 配置项（kebab-case 映射 + 默认值 + 豁免）
// ────────────────────────────────────────────────────────────────────

/// 构造一份不含 skill 新字段的完整 TOML（模拟既有配置文件，向后兼容）
fn toml_without_skill_fields() -> &'static str {
    r#"
[system]
log-level = "info"
snowflake-machine-id = 1
snowflake-node-id = 1
mode = "dev"

[gateway]
host = "0.0.0.0"
port = 8080
jwt-secret = "s"
jwt-exp-hours = 24

[agent]
mcp-enable = true
skill-enable = true
a2a-enable = true
workspace = "./workspace"
deno-path = "deno"
max-turns = 50
max-cost-usd = 5.0
tool-timeout-secs = 30
compaction-threshold = 400000
max-warm-records = 10
tool-output-max-bytes = 51200

[agent.llm]
base-url = "http://localhost:11434"
provider = "openai"
api-key = "sk"
model = "gpt-4"

[worker]
max-concurrency = 10

[database]
driver = "postgres"
host = "localhost"
port = 5432
username = "postgres"
password = "postgres"
db = "facai"
max-connections = 10

[redis]
host = "localhost"
port = 6379
password = ""
db = 0
"#
}

#[test]
fn toml解析_无skill新字段时使用默认值() {
    let cfg = crate::shared::config::loader::AppConfig::from_toml_str(toml_without_skill_fields())
        .unwrap();
    // 向后兼容：既有配置文件缺省时取安全默认（远程安装关、catalog 上限 50、workspace 不信任）
    assert!(!cfg.agent.skill_remote_enabled);
    assert_eq!(cfg.agent.skill_max_catalog, 50);
    assert!(!cfg.agent.skill_trust_workspace);
    assert!(cfg.collect_errors().is_empty());
}

#[test]
fn toml解析_含skill新字段_kebab_case映射正确() {
    let toml_str = r#"
[system]
log-level = "info"
snowflake-machine-id = 1
snowflake-node-id = 1
mode = "dev"

[gateway]
host = "0.0.0.0"
port = 8080
jwt-secret = "s"
jwt-exp-hours = 24

[agent]
mcp-enable = true
skill-enable = true
skill-remote-enabled = true
skill-max-catalog = 100
skill-trust-workspace = true
a2a-enable = true
workspace = "./workspace"
deno-path = "deno"
max-turns = 50
max-cost-usd = 5.0
tool-timeout-secs = 30
compaction-threshold = 400000
max-warm-records = 10
tool-output-max-bytes = 51200

[agent.llm]
base-url = "http://localhost:11434"
provider = "openai"
api-key = "sk"
model = "gpt-4"

[worker]
max-concurrency = 10

[database]
driver = "postgres"
host = "localhost"
port = 5432
username = "postgres"
password = "postgres"
db = "facai"
max-connections = 10

[redis]
host = "localhost"
port = 6379
password = ""
db = 0
"#;
    let cfg = crate::shared::config::loader::AppConfig::from_toml_str(toml_str).unwrap();
    assert!(cfg.agent.skill_remote_enabled);
    assert_eq!(cfg.agent.skill_max_catalog, 100);
    assert!(cfg.agent.skill_trust_workspace);
    assert!(cfg.collect_errors().is_empty());
}

#[test]
fn skill_max_catalog为零时豁免校验() {
    let mut cfg = valid_config();
    // 0 = 不限制 catalog 上限（豁免名单，不参与"必须大于 0"校验）
    cfg.agent.skill_max_catalog = 0;
    assert!(cfg.collect_errors().is_empty());
}

// ────────────────────────────────────────────────────────────────────
// plan 16：searxng-url 配置项（Option 缺省 + kebab-case 映射）
// ────────────────────────────────────────────────────────────────────

#[test]
fn toml解析_searxng_url缺省为None() {
    // 既有 TOML 不含 searxng-url，应解析为 None（向后兼容）
    let cfg = crate::shared::config::loader::AppConfig::from_toml_str(toml_without_skill_fields())
        .unwrap();
    assert!(cfg.agent.searxng_url.is_none());
    assert!(cfg.collect_errors().is_empty());
}

#[test]
fn toml解析_searxng_url_kebab_case映射正确() {
    let toml_str = r#"
[system]
log-level = "info"
snowflake-machine-id = 1
snowflake-node-id = 1
mode = "dev"

[gateway]
host = "0.0.0.0"
port = 8080
jwt-secret = "s"
jwt-exp-hours = 24

[agent]
mcp-enable = true
skill-enable = true
a2a-enable = true
workspace = "./workspace"
deno-path = "deno"
max-turns = 50
max-cost-usd = 5.0
tool-timeout-secs = 30
compaction-threshold = 400000
max-warm-records = 10
tool-output-max-bytes = 51200
searxng-url = "http://localhost:8080"

[agent.llm]
base-url = "http://localhost:11434"
provider = "openai"
api-key = "sk"
model = "gpt-4"

[worker]
max-concurrency = 10

[database]
driver = "postgres"
host = "localhost"
port = 5432
username = "postgres"
password = "postgres"
db = "facai"
max-connections = 10

[redis]
host = "localhost"
port = 6379
password = ""
db = 0
"#;
    let cfg = crate::shared::config::loader::AppConfig::from_toml_str(toml_str).unwrap();
    assert_eq!(
        cfg.agent.searxng_url.as_deref(),
        Some("http://localhost:8080"),
        "searxng-url 应映射到 searxng_url"
    );
    assert!(cfg.collect_errors().is_empty());
}
