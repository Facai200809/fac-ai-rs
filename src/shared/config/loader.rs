use serde::Deserialize;
use std::path::Path;

/// 应用配置根结构
#[derive(Debug, Deserialize, Clone)]
pub struct AppConfig {
    pub gateway: GatewayConfig,
    pub agent: AgentConfig,
    pub worker: WorkerConfig,
    pub database: DatabaseConfig,
    pub redis: RedisConfig,
}

/// Gateway（HTTP 网关）配置
#[derive(Debug, Deserialize, Clone)]
pub struct GatewayConfig {
    pub host: String,
    pub port: u16,
}

/// Agent 配置
#[derive(Debug, Deserialize, Clone)]
pub struct AgentConfig {
    #[serde(rename = "mcp-enable")]
    pub mcp_enable: bool,
    #[serde(rename = "skill-enable")]
    pub skill_enable: bool,
    #[serde(rename = "a2a-enable")]
    pub a2a_enable: bool,
    pub llm: LlmConfig,
}

/// LLM Provider 配置
#[derive(Debug, Deserialize, Clone)]
pub struct LlmConfig {
    #[serde(rename = "base-url")]
    pub base_url: String,
    pub provider: String,
    #[serde(rename = "api-key")]
    pub api_key: String,
    pub model: String,
}

/// Worker 配置
#[derive(Debug, Deserialize, Clone)]
pub struct WorkerConfig {
    #[serde(rename = "max-concurrency")]
    pub max_concurrency: usize,
}

/// 数据库配置
#[derive(Debug, Deserialize, Clone)]
pub struct DatabaseConfig {
    pub driver: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub db: String,
    #[serde(rename = "max-connections")]
    pub max_connections: u32,
}

/// Redis 配置
#[derive(Debug, Deserialize, Clone)]
pub struct RedisConfig {
    pub host: String,
    pub port: u16,
    pub password: String,
    pub db: u8,
}

impl DatabaseConfig {
    /// 构造数据库连接 URL，如 `postgres://postgres:postgres@localhost:5432/mas`
    pub fn url(&self) -> String {
        match self.driver.as_str() {
            "postgres" | "postgresql" => format!(
                "postgres://{}:{}@{}:{}/{}",
                self.username, self.password, self.host, self.port, self.db
            ),
            "mysql" => format!(
                "mysql://{}:{}@{}:{}/{}",
                self.username, self.password, self.host, self.port, self.db
            ),
            other => format!(
                "{}://{}:{}@{}:{}/{}",
                other, self.username, self.password, self.host, self.port, self.db
            ),
        }
    }
}

impl RedisConfig {
    /// 构造 Redis 连接 URL，如 `redis://:password@localhost:6379/0`
    pub fn url(&self) -> String {
        if self.password.is_empty() {
            format!("redis://{}:{}/{}", self.host, self.port, self.db)
        } else {
            format!(
                "redis://:{}@{}:{}/{}",
                self.password, self.host, self.port, self.db
            )
        }
    }
}

impl AppConfig {
    /// 从 TOML 文件加载配置
    pub fn from_file(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path.as_ref())?;
        Self::from_str(&content)
    }

    /// 从字符串解析配置
    pub fn from_str(content: &str) -> anyhow::Result<Self> {
        let config: AppConfig = toml::from_str(content)?;
        Ok(config)
    }

    /// 校验配置：所有字段必填，缺失或非法值统一收集后打印并直接退出进程。
    ///
    /// 注意：字段是否“存在”由 serde 在解析阶段保证（缺字段会直接报错）；
    /// 这里负责语义校验（非空、取值范围等），任一校验不过即 `exit(1)`。
    pub fn validate(&self) {
        let mut errors: Vec<String> = Vec::new();

        // gateway
        if self.gateway.host.trim().is_empty() {
            errors.push("gateway.host 不能为空".into());
        }
        if self.gateway.port == 0 {
            errors.push("gateway.port 必须大于 0".into());
        }

        // agent.llm
        let llm = &self.agent.llm;
        if llm.base_url.trim().is_empty() {
            errors.push("agent.llm.base-url 不能为空".into());
        }
        if llm.provider.trim().is_empty() {
            errors.push("agent.llm.provider 不能为空".into());
        }
        if llm.api_key.trim().is_empty() {
            errors.push("agent.llm.api-key 不能为空".into());
        }
        if llm.model.trim().is_empty() {
            errors.push("agent.llm.model 不能为空".into());
        }

        // worker
        if self.worker.max_concurrency == 0 {
            errors.push("worker.max-concurrency 必须大于 0".into());
        }

        // database
        if self.database.driver.trim().is_empty() {
            errors.push("database.driver 不能为空".into());
        }
        if self.database.host.trim().is_empty() {
            errors.push("database.host 不能为空".into());
        }
        if self.database.port == 0 {
            errors.push("database.port 必须大于 0".into());
        }
        if self.database.username.trim().is_empty() {
            errors.push("database.username 不能为空".into());
        }
        if self.database.db.trim().is_empty() {
            errors.push("database.db 不能为空".into());
        }
        if self.database.max_connections == 0 {
            errors.push("database.max-connections 必须大于 0".into());
        }

        // redis
        if self.redis.host.trim().is_empty() {
            errors.push("redis.host 不能为空".into());
        }
        if self.redis.port == 0 {
            errors.push("redis.port 必须大于 0".into());
        }

        if !errors.is_empty() {
            eprintln!("配置校验失败：");
            for e in &errors {
                eprintln!("  - {e}");
            }
            std::process::exit(1);
        }
    }
}
