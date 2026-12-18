//! `shared/config` 模块单元测试。
//!
//! 覆盖两块功能：
//! 1. [`AppConfig::collect_errors`] 的语义校验：合法配置通过、字符串空值收集、
//!    数值零值收集、豁免字段正确跳过、嵌套对象字段路径拼接（含 serde rename）。
//! 2. `DatabaseConfig::url()` / `RedisConfig::url()` 的 percent-encoding：密码中
//!    `#`、`@`、`/`、`:` 等特殊字符被正确编码，不会破坏 URL 结构。

use crate::shared::config::loader::{
    AgentConfig, AppConfig, DatabaseConfig, GatewayConfig, OpenConfig, ProcessRole, RedisConfig,
    SystemConfig, WorkerConfig,
};

/// 构造一份各字段均合法的基准配置，供各测试在其基础上篡改单个字段。
///
/// 注意 `redis.password`（空）与 `redis.db`（0）本就属于豁免字段，
/// 这里取“空 / 零”值仍视为合法配置。
fn valid_config() -> AppConfig {
    AppConfig {
        kb: None,
        system: SystemConfig {
            log_level: "info".into(),
            snowflake_machine_id: 1,
            snowflake_node_id: 1,
            mode: "dev".into(),
        },
        gateway: GatewayConfig {
            host: "0.0.0.0".into(),
            port: 8080,
            jwt_secret: Some("test-secret".into()),
            jwt_exp_hours: 24,
        },
        agent: AgentConfig {
            mcp_enable: true,
            skill_enable: true,
            skill_max_catalog: 50,
            skills_dir: "skills".into(),
            skill_import_staging: ".skill-import-staging".into(),
            mcp_max_servers: 10,
            mcp_secret_key: None,
            a2a_enable: true,
            workspace: "./workspace".into(),
            deno_path: "deno".into(),
            python_path: "python".into(),
            max_turns: 50,
            max_cost_cny: 5.0,
            tool_timeout_secs: 30,
            compaction_threshold: 400_000,
            max_warm_records: 10,
            tool_output_max_bytes: 51200,
            searxng_url: None,
            mcp_assemble_concurrency: 4,
            mcp_connect_max_retries: 2,
            mcp_connect_retry_backoff_ms: 200,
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
        doc_mcp: None,
        llm: None,
        policy: None,
        open: None,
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
    // skills_dir 经 #[serde(rename = "skills-dir")] 序列化，路径应为 agent.skills-dir，
    // 同时验证“嵌套对象下钻”与“rename 后的 kebab-case 拼接”两件事。
    // （plan 24 移除 agent.llm 段，改用 agent 层现有嵌套 String 字段 skills_dir 演示。）
    let mut cfg = valid_config();
    cfg.agent.skills_dir = String::new();
    assert_eq!(
        cfg.collect_errors(),
        vec!["agent.skills-dir 不能为空"]
    );

    // 空白字符串经 trim() 后同样判空
    let mut cfg = valid_config();
    cfg.agent.skills_dir = " ".into();
    assert_eq!(
        cfg.collect_errors(),
        vec!["agent.skills-dir 不能为空"]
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
max-cost-cny = 5.0
tool-timeout-secs = 30
compaction-threshold = 400000
max-warm-records = 10
tool-output-max-bytes = 51200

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
max-cost-cny = 5.0
tool-timeout-secs = 30
compaction-threshold = 400000
max-warm-records = 10
tool-output-max-bytes = 51200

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
    // 向后兼容：既有配置文件缺省时取安全默认（catalog 上限 50）
    assert_eq!(cfg.agent.skill_max_catalog, 50);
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
skill-max-catalog = 100
a2a-enable = true
workspace = "./workspace"
deno-path = "deno"
max-turns = 50
max-cost-cny = 5.0
tool-timeout-secs = 30
compaction-threshold = 400000
max-warm-records = 10
tool-output-max-bytes = 51200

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
    assert_eq!(cfg.agent.skill_max_catalog, 100);
    assert!(cfg.collect_errors().is_empty());
}

#[test]
fn kb_kg字段缺省关闭时豁免校验() {
    // ADR-067：kg 缺省关闭，kg-api-key/base-url/model 空串与 kg-max-gleaning=0
    // 均为合法缺省，不参与通用非空/非零校验（开启时由 kg::from_config 兜底校验）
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
max-cost-cny = 5.0
tool-timeout-secs = 30
compaction-threshold = 400000
max-warm-records = 10
tool-output-max-bytes = 51200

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

[kb]
enable = false
embedding-provider = "openai-compat"
embedding-base-url = "http://localhost:1234/v1"
embedding-api-key = ""
embedding-model = "bge-m3"
embedding-dim = 1024
embedding-batch-size = 16
search-top-k = 5
recall-n = 50
chunk-max-chars = 1600
chunk-overlap-chars = 200
rerank-enable = false
rerank-base-url = ""
rerank-api-key = ""
rerank-model = ""
kg-enable = false
kg-base-url = ""
kg-api-key = ""
kg-model = ""
kg-max-gleaning = 0
kg-similarity-threshold = 0.9
"#;
    let cfg = crate::shared::config::loader::AppConfig::from_toml_str(toml_str).unwrap();
    assert!(cfg.kb.is_some());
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
// searxng-url 配置项（Option 缺省 + kebab-case 映射）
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
max-cost-cny = 5.0
tool-timeout-secs = 30
compaction-threshold = 400000
max-warm-records = 10
tool-output-max-bytes = 51200
searxng-url = "http://localhost:8080"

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

// ────────────────────────────────────────────────────────────────────
// plan 057-058 步骤 04：按进程角色校验（ProcessRole / validate_for）
// ────────────────────────────────────────────────────────────────────

/// 构造「open 角色」的合法配置：有 `[open]` 段、无 `jwt-secret`。
fn valid_open_config() -> AppConfig {
    let mut cfg = valid_config();
    cfg.gateway.jwt_secret = None;
    cfg.open = Some(OpenConfig {
        host: "0.0.0.0".into(),
        port: 8443,
        external_auto_provision: true,
    });
    cfg
}

#[test]
fn open角色_合法配置通过校验() {
    let cfg = valid_open_config();
    assert!(
        cfg.collect_errors_for(ProcessRole::OpenGateway).is_empty(),
        "open 角色：有 [open] 段 + 无 jwt-secret 应合法"
    );
}

#[test]
fn open角色_持有jwt_secret时拒绝启动() {
    // **本步最关键的断言**（决策 7 的「要求缺失」而非「允许缺失」）：
    // 若只把 jwt-secret 改 Option 并允许为空，运维拿完整 config.toml 启 open 进程也能起来，
    // 密钥面收敛就白做了。
    let mut cfg = valid_open_config();
    cfg.gateway.jwt_secret = Some("leaked-internal-secret".into());

    let errors = cfg.collect_errors_for(ProcessRole::OpenGateway);
    assert_eq!(errors.len(), 1, "只应报一条：{errors:?}");
    assert!(
        errors[0].contains("gateway.jwt-secret 必须留空"),
        "文案应直指 ADR-057 决策 7：{errors:?}"
    );
    assert!(
        errors[0].contains("fac gateway"),
        "文案应给出「若确需内网网关」的指引：{errors:?}"
    );
}

#[test]
fn open角色_置空串同样判为持有了密钥() {
    // 关键陷阱：`jwt-secret = ""` 得到 `Some("")`，与省略键（`None`）不是一回事。
    // 运维按「留空」的直觉写成空串会静默获得一个「有密钥的 open 进程」。
    let mut cfg = valid_open_config();
    cfg.gateway.jwt_secret = Some(String::new());

    let errors = cfg.collect_errors_for(ProcessRole::OpenGateway);
    assert!(
        errors.iter().any(|e| e.contains("gateway.jwt-secret 必须留空")),
        "置空串应被判为「持有密钥」：{errors:?}"
    );
}

#[test]
fn open角色_缺open段时拒绝启动() {
    let mut cfg = valid_open_config();
    cfg.open = None;

    let errors = cfg.collect_errors_for(ProcessRole::OpenGateway);
    assert_eq!(errors.len(), 1, "只应报一条：{errors:?}");
    assert!(errors[0].contains("[open] 配置段"), "{errors:?}");
}

#[test]
fn open角色_同时缺open段与持有密钥时报两条() {
    let mut cfg = valid_open_config();
    cfg.open = None;
    cfg.gateway.jwt_secret = Some("x".into());

    let errors = cfg.collect_errors_for(ProcessRole::OpenGateway);
    assert_eq!(errors.len(), 2, "两个独立问题应各报一条：{errors:?}");
}

#[test]
fn open角色_workspace为空由通用非空校验收集() {
    // ADR-057 决策 9：open 必须与 Worker 共享 workspace。
    // 该条不另写角色检查（避免同一问题两条错误），由通用非空校验承担。
    let mut cfg = valid_open_config();
    cfg.agent.workspace = String::new();

    let errors = cfg.collect_errors_for(ProcessRole::OpenGateway);
    assert_eq!(errors, vec!["agent.workspace 不能为空"]);
}

#[test]
fn 非open角色_不要求open段存在() {
    // 设计要点 8：单机部署用一份 config.toml 同时供 gateway / worker 使用，
    // 不带 [open] 段是无害的 → 只有 open 角色才要求该段存在
    let cfg = valid_config(); // open: None
    for role in [
        ProcessRole::Gateway,
        ProcessRole::Worker,
        ProcessRole::Agent,
        ProcessRole::Maintenance,
    ] {
        assert!(
            !cfg.collect_errors_for(role)
                .iter()
                .any(|e| e.contains("[open]")),
            "{role:?} 不应因缺 [open] 段报错"
        );
    }
}

#[test]
fn 非open角色_带合法open段不影响校验() {
    // 反之：带上（合法的）[open] 段也不应产生任何错误——
    // 这样「一份 config.toml 供全部进程」才是可行的
    let mut cfg = valid_config();
    cfg.open = Some(OpenConfig {
        host: "0.0.0.0".into(),
        port: 8443,
        external_auto_provision: true,
    });
    for role in [
        ProcessRole::Gateway,
        ProcessRole::Worker,
        ProcessRole::Agent,
        ProcessRole::Maintenance,
    ] {
        assert!(
            cfg.collect_errors_for(role).is_empty(),
            "{role:?} 应通过：{:?}",
            cfg.collect_errors_for(role)
        );
    }
}

#[test]
fn 非open角色_缺jwt_secret时拒绝启动() {
    // 回归等价物：改造前 `jwt_secret` 是必填 String，缺键即解析失败。
    // 改 Option + skip_serializing_if 后 `None` 不出现在 JSON 里，
    // 通用非空校验遍历不到 → 必须由角色检查兜住。
    let mut cfg = valid_config();
    cfg.gateway.jwt_secret = None;

    for role in [
        ProcessRole::Gateway,
        ProcessRole::Worker,
        ProcessRole::Agent,
        ProcessRole::Maintenance,
    ] {
        let errors = cfg.collect_errors_for(role);
        assert_eq!(errors.len(), 1, "{role:?} 应报一条：{errors:?}");
        assert!(
            errors[0].contains("gateway.jwt-secret 不能为空"),
            "{role:?} 的文案应指向决策 7：{errors:?}"
        );
    }
}

#[test]
fn 非open角色_有jwt_secret时正常通过() {
    let cfg = valid_config();
    for role in [
        ProcessRole::Gateway,
        ProcessRole::Worker,
        ProcessRole::Agent,
        ProcessRole::Maintenance,
    ] {
        assert!(
            cfg.collect_errors_for(role).is_empty(),
            "{role:?} 应通过：{:?}",
            cfg.collect_errors_for(role)
        );
    }
}

#[test]
fn collect_errors与collect_errors_for_gateway口径一致() {
    // `collect_errors` 保留为 `ProcessRole::Gateway` 的薄封装（既有调用点回归）
    let cfg = valid_config();
    assert_eq!(
        cfg.collect_errors(),
        cfg.collect_errors_for(ProcessRole::Gateway)
    );
}

#[test]
fn toml解析_open段_kebab_case映射与默认值() {
    let toml_str = r#"
[system]
log-level = "info"
snowflake-machine-id = 1
snowflake-node-id = 1
mode = "product"

[gateway]
host = "127.0.0.1"
port = 8080
jwt-exp-hours = 24

[open]
host = "0.0.0.0"
port = 8443

[agent]
mcp-enable = false
skill-enable = false
a2a-enable = false
workspace = "/srv/facai/workspace"
deno-path = "deno"
max-turns = 1
max-cost-cny = 1.0
tool-timeout-secs = 1
max-warm-records = 1
tool-output-max-bytes = 1

[worker]
max-concurrency = 1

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

    let open = cfg.open.as_ref().expect("[open] 段应解析成功");
    assert_eq!(open.host, "0.0.0.0");
    assert_eq!(open.port, 8443);
    assert!(
        open.external_auto_provision,
        "external-auto-provision 缺省为 true（开箱可用，关闭是显式收紧动作）"
    );
    assert!(
        cfg.gateway.jwt_secret.is_none(),
        "省略 jwt-secret 键应得到 None（这正是 open 进程的正确状态）"
    );
    assert!(
        cfg.collect_errors_for(ProcessRole::OpenGateway).is_empty(),
        "该模板应通过 open 角色校验：{:?}",
        cfg.collect_errors_for(ProcessRole::OpenGateway)
    );
}

#[test]
fn toml解析_缺open段时为None() {
    let cfg = crate::shared::config::loader::AppConfig::from_toml_str(toml_without_skill_fields())
        .unwrap();
    assert!(cfg.open.is_none(), "既有配置无 [open] 段 → None（向后兼容）");
}
