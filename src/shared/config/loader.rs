use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 进程角色——决定配置裁剪形态与校验口径（ADR-057 决策 7）。
///
/// 角色是**装载与校验维度**，不是权限维度：它不是运行时 ACL，只回答
/// 「这个进程按哪些默认值 / 哪些必填项装载配置」。
///
/// `config/` 是叶子模块，不能依赖 `cli`，故枚举定义在此、
/// 「子命令 → 角色」的映射放在 `cli/mod.rs`（`cli → shared` 合法方向）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessRole {
    /// 内网 HTTP 网关（`fac gateway`）：全量配置
    Gateway,
    /// 公网开放网关（`fac open-gateway`）：裁剪配置，不持内部密钥
    OpenGateway,
    /// 后台 Worker（`fac worker`）：需 agent 段与 LLM 私钥
    Worker,
    /// Agent CLI / REPL（`fac agent`）
    Agent,
    /// 其余维护型子命令（migration / admin / skill / mcp / test / gen-doc / doc-mcp-server）
    Maintenance,
}

/// 应用配置根结构
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct AppConfig {
    pub system: SystemConfig,
    pub gateway: GatewayConfig,
    pub agent: AgentConfig,
    pub worker: WorkerConfig,
    pub database: DatabaseConfig,
    pub redis: RedisConfig,
    /// doc MCP 服务配置（可选段，ADR-029；缺省 None，doc-mcp-server 子命令按默认值启动）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_mcp: Option<DocMcpConfig>,
    /// `[llm]` RSA 公私钥配置段（ADR-033 决策 2：密钥按角色加载，写入配置文件；
    /// gateway 持公钥、agent/worker 持私钥，单进程只加载所需那一把，可空）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm: Option<LlmKeyConfig>,
    /// `[policy]` 策略清单覆盖段（ADR-043）——可覆盖各白名单/黑名单，重启生效；缺省 None 回退硬编码默认
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<crate::shared::policy::PolicyConfig>,
    /// `[open]` 段——开放网关专属配置（ADR-057 决策 8）。
    ///
    /// 非 open 角色**不校验**本段（单机部署可用一份 config.toml 同时供 gateway / worker 使用，
    /// 带上本段是无害的，便于维护一份模板）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<OpenConfig>,
    /// `[kb]` 知识库配置段（ADR-064；缺省 None = 知识库能力关闭，
    /// agent 不装配 kb_search、worker 不跑 ingestion）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kb: Option<KbConfig>,
}

/// `[kb]` 知识库配置段（ADR-064）。
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct KbConfig {
    /// 知识库能力总开关（默认 false：关闭时不装配工具、不跑流水线）
    #[serde(default)]
    pub enable: bool,
    /// embedding provider，一期仅 "openai-compat"
    #[serde(rename = "embedding-provider", default = "default_embedding_provider")]
    pub embedding_provider: String,
    /// OpenAI 兼容端点根地址（如 https://api.openai.com/v1、http://ollama:11434/v1）
    #[serde(rename = "embedding-base-url", default)]
    pub embedding_base_url: String,
    /// embedding api-key（兼容端点需要时填；Ollama 等本地端点可空）
    #[serde(rename = "embedding-api-key", default)]
    pub embedding_api_key: String,
    /// embedding 模型名
    #[serde(rename = "embedding-model", default = "default_embedding_model")]
    pub embedding_model: String,
    /// 向量维度（必须与模型输出一致；HNSW 检索按 cosine）
    #[serde(rename = "embedding-dim", default = "default_embedding_dim")]
    pub embedding_dim: u32,
    /// 单次 embedding 请求批量大小
    #[serde(rename = "embedding-batch-size", default = "default_embedding_batch_size")]
    pub embedding_batch_size: usize,
    /// kb_search 默认返回条数
    #[serde(rename = "search-top-k", default = "default_search_top_k")]
    pub search_top_k: usize,
    /// 混合检索每通道召回数（向量/关键词各取 N 后 RRF 融合，ADR-065）
    #[serde(rename = "recall-n", default = "default_recall_n")]
    pub recall_n: usize,
    /// rerank 精排开关（缺省 false：仅 RRF 融合序，ADR-065 决策 3）
    #[serde(rename = "rerank-enable", default)]
    pub rerank_enable: bool,
    /// rerank 兼容端点根地址（Jina/Cohere/BGE 兼容 /rerank）
    #[serde(rename = "rerank-base-url", default)]
    pub rerank_base_url: String,
    /// rerank api-key
    #[serde(rename = "rerank-api-key", default)]
    pub rerank_api_key: String,
    /// rerank 模型名
    #[serde(rename = "rerank-model", default)]
    pub rerank_model: String,
    /// 切片目标最大字符数
    #[serde(rename = "chunk-max-chars", default = "default_chunk_max_chars")]
    pub chunk_max_chars: usize,
    /// 切片重叠字符数
    #[serde(rename = "chunk-overlap-chars", default = "default_chunk_overlap_chars")]
    pub chunk_overlap_chars: usize,
    /// KG 通道开关（ADR-067，缺省 false：检索不含 KG 通道，与 rerank 同策略）
    #[serde(rename = "kg-enable", default)]
    pub kg_enable: bool,
    /// KG 抽取/关键词提取用的 OpenAI 兼容 chat 模型名（建议便宜小模型）
    #[serde(rename = "kg-model", default)]
    pub kg_model: String,
    /// KG chat 端点根地址（OpenAI 兼容 /chat/completions）
    #[serde(rename = "kg-base-url", default)]
    pub kg_base_url: String,
    /// KG chat 端点 api-key（本地端点可空）
    #[serde(rename = "kg-api-key", default)]
    pub kg_api_key: String,
    /// 抽取 gleaning 追问轮数（0 = 不追问，ADR-067 决策 3）
    #[serde(rename = "kg-max-gleaning", default = "default_kg_max_gleaning")]
    pub kg_max_gleaning: u32,
    /// 实体向量相似合并阈值（同类型 cosine >= 阈值合并，ADR-067 决策 3）
    #[serde(
        rename = "kg-similarity-threshold",
        default = "default_kg_similarity_threshold"
    )]
    pub kg_similarity_threshold: f32,
}

fn default_embedding_provider() -> String {
    "openai-compat".to_string()
}
fn default_embedding_model() -> String {
    "text-embedding-3-small".to_string()
}
fn default_embedding_dim() -> u32 {
    1536
}
fn default_embedding_batch_size() -> usize {
    32
}
fn default_search_top_k() -> usize {
    5
}
fn default_recall_n() -> usize {
    50
}
fn default_chunk_max_chars() -> usize {
    1600
}
fn default_kg_max_gleaning() -> u32 {
    0
}
fn default_kg_similarity_threshold() -> f32 {
    0.9
}
fn default_chunk_overlap_chars() -> usize {
    200
}

/// `[open]` 段——开放网关（`fac open-gateway`）专属配置（ADR-057 决策 8）。
///
/// 独立成段而非并入 `[gateway]`：①open 是独立进程、独立监听地址；
/// ②段的存在本身就是「我按开放角色启动」的信号（见 `validate_for` 的反向检查）；
/// ③避免 `[gateway] host` 的「内网绑 `127.0.0.1`」与 open 的「公网绑 `0.0.0.0`」在同一段里语义打架。
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct OpenConfig {
    /// 监听地址。open 是唯一公网入口（ADR-057 决策 8），故生产应为 `0.0.0.0` / 具体公网网卡；
    /// 反之内网 gateway 的 `[gateway] host` 不得绑 `0.0.0.0`。
    /// 该约束由部署侧保证（`DEPLOYMENT.md` §5 检查清单），不在代码层强校验——
    /// 代码层无法区分「这台机器的公网网卡 IP」与「内网 IP」。
    pub host: String,
    pub port: u16,
    /// 外部身份自动开户开关（ADR-058 决策 7 的应用级开关）。
    /// `false` 时未开户的外部标识一律 401，不建号。
    #[serde(rename = "external-auto-provision", default = "default_true")]
    pub external_auto_provision: bool,
}

/// `[open] external-auto-provision` 的默认值（true：开箱即可用最省事，
/// 关闭是「收紧」动作，由运维显式声明）。
fn default_true() -> bool {
    true
}

/// `[llm]` RSA 公私钥配置段（ADR-033 决策 2）。
///
/// 两个 PEM 均为 `Option`——按角色加载：
/// - gateway（写侧）只加载 `public-key-pem`（加密 api-key 落库，不持私钥）；
/// - agent/worker（读侧）只加载 `private-key-pem`（解密 api-key，不持公钥）。
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct LlmKeyConfig {
    /// RSA 公钥 PEM（gateway 写侧：加密 api-key；可空）
    #[serde(rename = "public-key-pem", default, skip_serializing_if = "Option::is_none")]
    pub public_key_pem: Option<String>,
    /// RSA 私钥 PEM（agent/worker 读侧：解密 api-key；可空）
    #[serde(rename = "private-key-pem", default, skip_serializing_if = "Option::is_none")]
    pub private_key_pem: Option<String>,
    /// 跳过 TLS 证书校验（全局开关，ASR 缺省 false）。自建网关证书不受信任时置 true；
    /// 落到 `ResolvedLlmEndpoint` 供 `build_client` 走 `with_reqwest` 注入
    /// `danger_accept_invalid_certs(true)`。生产慎用（关闭校验暴露 MITM）。
    #[serde(rename = "tls-insecure", default)]
    pub tls_insecure: bool,
}

/// Doc MCP 服务配置（ADR-029：独立应用层服务，默认本机监听）
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct DocMcpConfig {
    /// 监听地址（默认 127.0.0.1，仅本机）。
    /// 内网 / 公网接入时改为 0.0.0.0 / :: / 具体内网 IP——host 非回环时服务自动放开
    /// rmcp Host 校验（用户已确认方案 B，见计划 21 步骤 6 设计要点 2），只改 host 即达内网接入。
    pub host: String,
    /// 监听端口（默认 8081，避开 gateway 8080）
    pub port: u16,
    /// openapi.yaml 路径（相对进程 cwd，与 fac gen-doc 默认输出一致）
    #[serde(rename = "openapi-path", default = "default_openapi_path")]
    pub openapi_path: String,
}

impl Default for DocMcpConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 8081,
            openapi_path: default_openapi_path(),
        }
    }
}

/// openapi-path 默认值（与 fac gen-doc 无 -o 时的默认输出一致）
fn default_openapi_path() -> String {
    "openapi.yaml".to_string()
}

/// 系统级配置（日志级别、雪花 ID、运行模式等）
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct SystemConfig {
    #[serde(rename = "log-level")]
    pub log_level: String,
    #[serde(rename = "snowflake-machine-id")]
    pub snowflake_machine_id: i32,
    #[serde(rename = "snowflake-node-id")]
    pub snowflake_node_id: i32,
    /// 运行模式：`dev`（开发，console + file 双路）或 `product`（生产，仅 file）
    pub mode: String,
}

/// Gateway（HTTP 网关）配置
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct GatewayConfig {
    pub host: String,
    pub port: u16,
    /// JWT 签名密钥（HMAC-SHA256），生产环境务必使用高强度随机串。
    ///
    /// `Option`：**open 进程没有它才是正确状态**（ADR-057 决策 7）。
    /// 改为 `Option` 使这一事实在类型层可见——而不是靠「空串」这种隐式约定。
    /// `skip_serializing_if` 让 `None` 在语义校验时根本不出现在 JSON 里（天然免于非空校验），
    /// 故无需给 `jwt-secret` 加豁免表条目。
    #[serde(rename = "jwt-secret", default, skip_serializing_if = "Option::is_none")]
    pub jwt_secret: Option<String>,
    /// JWT 有效期（小时）
    #[serde(rename = "jwt-exp-hours")]
    pub jwt_exp_hours: i64,
}

/// Agent 配置
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct AgentConfig {
    #[serde(rename = "mcp-enable")]
    pub mcp_enable: bool,
    #[serde(rename = "skill-enable")]
    pub skill_enable: bool,
    /// catalog 注入上限（防技能目录膨胀），默认 50
    #[serde(rename = "skill-max-catalog", default = "default_skill_max_catalog")]
    pub skill_max_catalog: usize,
    #[serde(rename = "a2a-enable")]
    pub a2a_enable: bool,

    /// 技能目录路径（相对于项目根目录），默认 "skills"
    #[serde(rename = "skills-dir", default = "default_skills_dir")]
    pub skills_dir: String,

    /// 技能导入临时目录（接收 zip 落盘 + 后台解压工作区），默认 ".skill-import-staging"
    #[serde(rename = "skill-import-staging", default = "default_skill_import_staging")]
    pub skill_import_staging: String,

    /// 沙箱 workspace 根目录
    pub workspace: String,

    /// Deno 二进制路径
    #[serde(rename = "deno-path")]
    pub deno_path: String,

    /// Python 可执行路径（默认 "python"，建议指向 uv 预装白名单库的 venv 的 bin/python）
    #[serde(rename = "python-path", default = "default_python_path")]
    pub python_path: String,

    /// 最大轮次（0 = 无限制，默认无限制）
    #[serde(rename = "max-turns")]
    pub max_turns: usize,

    /// 默认成本上限（元）
    #[serde(rename = "max-cost-cny")]
    pub max_cost_cny: f64,

    /// 单次工具超时（秒）
    #[serde(rename = "tool-timeout-secs")]
    pub tool_timeout_secs: u64,

    /// 单会话 MCP server 装配上限（防注册表膨胀；0 = 不限制），默认 10
    #[serde(rename = "mcp-max-servers", default = "default_mcp_max_servers")]
    pub mcp_max_servers: usize,

    /// MCP 密钥加密主密钥（hex 32 字节，取自 MCP_SECRET_KEY 环境变量）
    ///
    /// 用于 AES-256-GCM 加密 server auth_secret；留空则无法加密存储密钥
    /// （mcp-secret-key 为空的 server add 时报错）。
    #[serde(rename = "mcp-secret-key", default, skip_serializing_if = "Option::is_none")]
    pub mcp_secret_key: Option<String>,

    /// MCP 装配并发度（同时握手上限；1 = 串行回退），默认 4
    #[serde(rename = "mcp-assemble-concurrency", default = "default_mcp_assemble_concurrency")]
    pub mcp_assemble_concurrency: usize,

    /// MCP 瞬时错误最大重试次数（默认 2，最多 2 次额外重试）
    #[serde(rename = "mcp-connect-max-retries", default = "default_mcp_connect_max_retries")]
    pub mcp_connect_max_retries: u32,

    /// MCP 退避基间隔（毫秒，指数 backoff），默认 200
    #[serde(rename = "mcp-connect-retry-backoff-ms", default = "default_mcp_connect_retry_backoff_ms")]
    pub mcp_connect_retry_backoff_ms: u64,

    /// 上下文压缩 token 阈值（超过时触发 LLM 摘要压缩），默认 400000
    #[serde(rename = "compaction-threshold", default = "default_compaction_threshold")]
    pub compaction_threshold: usize,

    /// 温记忆最大注入条数，默认 10
    #[serde(rename = "max-warm-records")]
    pub max_warm_records: usize,

    /// 工具输出最大字节数（超出则截断 + 落盘），默认 51200（50KB）
    #[serde(rename = "tool-output-max-bytes")]
    pub tool_output_max_bytes: usize,

    /// 自托管 SearXNG 实例地址（如 "http://localhost:8080"）
    /// 未配置时为 None，web_search 调用时返回「未配置搜索后端」提示
    #[serde(rename = "searxng-url", default, skip_serializing_if = "Option::is_none")]
    pub searxng_url: Option<String>,
}

/// skill catalog 注入上限的默认值（50）
fn default_skill_max_catalog() -> usize {
    50
}

/// python-path 默认值：裸名 "python"，交由 OS PATH 解析（运行时由 runner 探测常见位置）
fn default_python_path() -> String {
    "python".to_string()
}

/// MCP server 装配上限的默认值（10）
fn default_mcp_max_servers() -> usize {
    10
}

/// MCP 装配并发度的默认值（4）
fn default_mcp_assemble_concurrency() -> usize {
    4
}

/// MCP 瞬时错误重试次数的默认值（2）
fn default_mcp_connect_max_retries() -> u32 {
    2
}

/// MCP 退避基间隔的默认值（200 毫秒）
fn default_mcp_connect_retry_backoff_ms() -> u64 {
    200
}

/// skills-dir 默认值
fn default_skills_dir() -> String {
    "skills".to_string()
}

/// skill-import-staging 默认值
fn default_skill_import_staging() -> String {
    ".skill-import-staging".to_string()
}

/// 上下文压缩 token 阈值的默认值（400000）
fn default_compaction_threshold() -> usize {
    400_000
}

/// Worker 配置
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct WorkerConfig {
    #[serde(rename = "max-concurrency")]
    pub max_concurrency: usize,

    /// PG 队列轮询间隔（秒），默认 2
    #[serde(rename = "poll-interval", default = "default_poll_interval")]
    pub poll_interval: u64,
}

/// poll-interval 默认值（2 秒）
fn default_poll_interval() -> u64 {
    2
}

/// 数据库配置
#[derive(Debug, Deserialize, Serialize, Clone)]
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
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct RedisConfig {
    pub host: String,
    pub port: u16,
    pub password: String,
    pub db: u8,
}

impl DatabaseConfig {
    /// 构造数据库连接 URL，如 `postgres://mas:****@localhost:5432/mas`
    ///
    /// 用户名和密码均经过 percent-encoding 处理，确保 `#`、`@`、`/` 等特殊字符
    /// 不会被 URL 解析器误认为结构分隔符。
    pub fn url(&self) -> String {
        let user = utf8_percent_encode(&self.username, NON_ALPHANUMERIC);
        let pwd = utf8_percent_encode(&self.password, NON_ALPHANUMERIC);
        match self.driver.as_str() {
            "postgres" | "postgresql" => {
                format!("postgres://{user}:{pwd}@{}:{}/{}", self.host, self.port, self.db)
            }
            "mysql" => {
                format!("mysql://{user}:{pwd}@{}:{}/{}", self.host, self.port, self.db)
            }
            other => {
                format!("{other}://{user}:{pwd}@{}:{}/{}", self.host, self.port, self.db)
            }
        }
    }
}

impl RedisConfig {
    /// 构造 Redis 连接 URL，如 `redis://:****@localhost:6379/0`
    ///
    /// 密码经过 percent-encoding 处理，确保 `#`、`@` 等特殊字符不会破坏 URL 解析。
    pub fn url(&self) -> String {
        if self.password.is_empty() {
            format!("redis://{}:{}/{}", self.host, self.port, self.db)
        } else {
            let pwd = utf8_percent_encode(&self.password, NON_ALPHANUMERIC);
            format!("redis://:{pwd}@{}:{}/{}", self.host, self.port, self.db)
        }
    }
}

impl AppConfig {
    /// 从 TOML 文件加载配置
    pub fn from_file(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path.as_ref())?;
        Self::from_toml_str(&content)
    }

    /// 从 TOML 字符串解析配置
    ///
    /// 方法名显式带 `_toml` 后缀，避免与 `std::str::FromStr::from_str` 混淆。
    pub fn from_toml_str(content: &str) -> anyhow::Result<Self> {
        let config: AppConfig = toml::from_str(content)?;
        Ok(config)
    }

    /// 校验配置：所有字段必填，缺失或非法值统一收集后打印并直接退出进程。
    ///
    /// 实现方式：将配置序列化为 JSON 后递归遍历所有叶子字段，按类型统一判定——
    /// 字符串字段 `trim()` 后不得为空，数值字段不得为 0，bool 字段无需校验。
    /// 需要豁免的字段（如密码可空、`redis.db` 可为 0）集中声明在 [`Self::EXEMPT_FIELDS`]。
    ///
    /// 注意：字段是否"存在"由 serde 在解析阶段保证（缺字段会直接报错）；
    /// 这里负责语义校验，任一校验不过即 `exit(1)`。
    ///
    /// 本入口等价于 [`ProcessRole::Gateway`]（全量口径），保留给既有调用点与单测；
    /// 生产入口用 [`Self::validate_for`]（角色来自子命令）。
    pub fn validate(&self) {
        self.validate_for(ProcessRole::Gateway)
    }

    /// 按进程角色校验配置；任一校验不过即打印全部错误并 `exit(1)`。
    pub fn validate_for(&self, role: ProcessRole) {
        let errors = self.collect_errors_for(role);
        if !errors.is_empty() {
            eprintln!("配置校验失败（角色：{role:?}）：");
            for e in &errors {
                eprintln!("  - {e}");
            }
            std::process::exit(1);
        }
    }

    /// 收集所有语义校验错误（不打印、不退出进程），全量口径（等同 `Gateway` 角色）。
    ///
    /// 与 [`validate()`](Self::validate) 共用核心校验逻辑，但仅返回错误列表，
    /// 便于单元测试断言。返回空 Vec 表示配置合法。
    pub fn collect_errors(&self) -> Vec<String> {
        self.collect_errors_for(ProcessRole::Gateway)
    }

    /// 收集按角色校验的错误列表（不打印、不退出，供单测断言）。
    ///
    /// 唯一的副作用分支：配置序列化失败（结构定义有误时才会发生）会直接 `exit(1)`，
    /// 因为此时无法执行任何语义校验。
    pub fn collect_errors_for(&self, role: ProcessRole) -> Vec<String> {
        let mut errors: Vec<String> = Vec::new();

        match serde_json::to_value(self) {
            Ok(value) => Self::collect_field_errors(&value, String::new(), &mut errors),
            Err(e) => {
                // 序列化已成功反序列化的配置结构几乎不可能失败；若失败说明结构定义有误，
                // 此时配置校验阶段日志通常尚未初始化，直接输出到 stderr 后退出。
                eprintln!("配置序列化失败，无法执行语义校验: {e}");
                std::process::exit(1);
            }
        }

        // mode 枚举校验：通用非空校验只覆盖空字符串，取值合法性在此补充。
        // 空值已由上面的通用校验收集，此处跳过避免重复报错。
        match self.system.mode.as_str() {
            "" | "dev" | "product" => {}
            other => errors.push(format!("system.mode 只允许 dev 或 product，当前为 {other}")),
        }

        self.collect_role_errors(role, &mut errors);

        errors
    }

    /// 角色专属检查项（ADR-057 决策 7）。
    ///
    /// - `OpenGateway`（**正向**）：`[open]` 段必须存在（否则无法确定监听地址）
    /// - `OpenGateway`（**反向，关键**）：`gateway.jwt-secret` **必须为 `None`**
    /// - 其余角色（**正向**）：`gateway.jwt-secret` 必须为 `Some`
    ///
    /// **反向检查是本节的另一半核心**：如果只是把 `jwt-secret` 改 `Option` 并允许为空，
    /// 运维把完整 config.toml 拿去启 open 进程也能起来——密钥面收敛白做。
    /// ADR-057 决策 7 的意图是「公网进程内存中不含 jwt_secret」，
    /// 故校验必须双向：open 角色带密钥即启动失败。
    ///
    /// 关于 `agent.workspace`：ADR-057 决策 9 要求它与 Worker 共享同一目录
    /// （`/media` 与 `/upload` 的硬前提）。该条已由通用非空校验覆盖（必填 String），
    /// 此处不重复收集，以免同一问题产生两条错误。
    fn collect_role_errors(&self, role: ProcessRole, errors: &mut Vec<String>) {
        if role == ProcessRole::OpenGateway {
            if self.open.is_none() {
                errors.push(
                    "缺 [open] 配置段——open 进程的监听地址取自 [open] host / port（ADR-057 决策 8）"
                        .to_string(),
                );
            }

            if self.gateway.jwt_secret.is_some() {
                errors.push(
                    "gateway.jwt-secret 必须留空——open 进程不得持有内部签名密钥（ADR-057 决策 7）。\
                     若确需内网网关，请用 fac gateway 启动。注意是**省略该键**而非置空串：\
                     置空串会得到 Some(\"\")，同样判为「持有了密钥」"
                        .to_string(),
                );
            }
            return;
        }

        // 非 open 角色：`jwt-secret` 必填。
        //
        // 为什么必须显式检查，而不能指望通用非空校验：
        // `jwt_secret` 是 `Option` 且带 `skip_serializing_if = "Option::is_none"`，
        // 值为 `None` 时该键**根本不出现在序列化结果里**，`collect_field_errors`
        // 遍历不到它（这正是「Option + skip 天然免于非空校验」的含义）。
        // 改造前它是必填 `String`——缺键直接解析失败，故本检查是**回归等价物**：
        // 缺省该键的配置在非 open 角色下仍须启动失败。
        if self.gateway.jwt_secret.is_none() {
            errors.push(
                "gateway.jwt-secret 不能为空——非 open 角色需要内部签名密钥（ADR-057 决策 7）。\
                 只有 fac open-gateway 要求省略该键"
                    .to_string(),
            );
        }
    }

    /// 豁免非空 / 非零校验的字段，路径为 serde 序列化后的 kebab-case 全路径。
    ///
    /// 这些字段允许取"空"值（空字符串或 0），不参与通用语义校验。
    const EXEMPT_FIELDS: &[&str] = &[
        "database.password",        // 密码可能为空（本地无密码开发环境）
        "redis.password",           // 同上
        "redis.db",                 // db 编号 0 是合法默认值
        "agent.skill-max-catalog",  // 0 = 不限制 catalog 上限
        "agent.mcp-max-servers",    // 0 = 不限制 MCP server 装配上限
        "agent.mcp-secret-key",     // 可为空（无加密密钥的 server 用 none 认证）
        "kb.embedding-api-key",     // 可为空（本地 Ollama/TEI 等端点免鉴权，ADR-064）
        "kb.rerank-api-key",        // 可为空（rerank 缺省关闭，ADR-065）
        "kb.rerank-base-url",       // 同上
        "kb.rerank-model",          // 同上
        "kb.kg-api-key",            // 可为空（KG 缺省关闭，ADR-067；开启时校验由 from_config 兜底）
        "kb.kg-base-url",           // 同上
        "kb.kg-model",              // 同上
        "kb.kg-max-gleaning",       // 0 = 不追问（合法缺省，ADR-067 决策 3）
        "llm.public-key-pem",       // [llm] 密钥按角色加载：gateway 持公钥，可空
        "llm.private-key-pem",      // [llm] 密钥按角色加载：agent/worker 持私钥，可空
    ];

    /// 递归遍历配置 JSON，按字段类型收集空字符串 / 零值错误。
    ///
    /// - `Value::Object`：拼接路径后继续下钻；
    /// - `Value::String`：`trim()` 后为空则报错（豁免字段除外）；
    /// - `Value::Number`：值为 0 则报错（豁免字段除外）；
    /// - bool / null / 数组等不做非空校验。
    fn collect_field_errors(value: &serde_json::Value, path: String, errors: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, val) in map {
                    let full_path = if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    Self::collect_field_errors(val, full_path, errors);
                }
            }
            serde_json::Value::String(s) => {
                if s.trim().is_empty() && !Self::EXEMPT_FIELDS.contains(&path.as_str()) {
                    errors.push(format!("{path} 不能为空"));
                }
            }
            serde_json::Value::Number(n) => {
                if let Some(num) = n.as_u64()
                    && num == 0
                    && !Self::EXEMPT_FIELDS.contains(&path.as_str())
                {
                    errors.push(format!("{path} 必须大于 0"));
                }
            }
            // bool / null / 数组等不做非空校验
            _ => {}
        }
    }
}
