use clap::Parser;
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

    // 进程角色由子命令决定，而配置校验按角色裁剪——故 CLI 解析必须上提到校验之前。
    // 这是 ARCHITECTURE.md §4.3「入口处加载并校验」在按角色校验后的必然顺序：
    // 任何一环后移都会导致「先用错误口径校验过，再发现角色不对」。
    let cli = cli::Cli::parse();
    cfg.validate_for(cli.role());

    // 初始化日志：file 路始终开启，console 路仅 dev 模式开启
    let _log_guard = shared::logger::logging::init(
        &cfg.system.log_level,
        cfg.system.mode == "dev",
    );

    // 雪花 ID 生成器在 cli::run 内按子命令角色初始化（worker +8 / open +16，见 ADR-050 / ADR-057）
    tracing::debug!("配置加载与初始化完成，分发到 CLI 子命令");
    cli::run(cfg, cli)
}
