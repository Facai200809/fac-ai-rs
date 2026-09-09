use fac_ai::{cli, shared};

fn main() -> anyhow::Result<()> {
    // 配置路径：优先取环境变量 FACAI_CONFIG（生产部署用，指向部署目录的 config.toml），
    // 否则退回源码树内的 default 路径（开发态）。
    // 注：env!("CARGO_MANIFEST_DIR") 为编译期宏，二进制脱离源码树后不可用，故生产必须走环境变量。
    let path = match std::env::var("FACAI_CONFIG") {
        Ok(p) if !p.is_empty() => p,
        _ => format!(
            "{}/src/shared/config/config.toml",
            env!("CARGO_MANIFEST_DIR")
        ),
    };
    let cfg = shared::config::loader::AppConfig::from_file(&path)?;
    cfg.validate();

    // 初始化日志：file 路始终开启，console 路仅 dev 模式开启
    let _log_guard = shared::logger::logging::init(
        &cfg.system.log_level,
        cfg.system.mode == "dev",
    );

    // 初始化雪花 ID 生成器
    shared::models::base::init_snowflake(
        cfg.system.snowflake_machine_id,
        cfg.system.snowflake_node_id,
    );

    tracing::debug!("配置加载与初始化完成，分发到 CLI 子命令");
    cli::run(cfg)
}
