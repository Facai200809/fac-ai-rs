use fac_ai::{cli, shared};

fn main() -> anyhow::Result<()> {
    // 配置由入口处加载一次，校验后向下传递（coding-rule §7）
    let path = format!(
        "{}/src/shared/config/config.toml",
        env!("CARGO_MANIFEST_DIR")
    );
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
