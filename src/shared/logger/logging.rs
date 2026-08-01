use tracing_subscriber::EnvFilter;

/// 初始化日志（全局只调用一次）
pub fn init() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();
}
