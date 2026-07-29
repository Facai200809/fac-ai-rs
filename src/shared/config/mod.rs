pub mod loader;

// config.toml 作为配置模板，通过 include_str! 在编译时嵌入
pub const DEFAULT_CONFIG: &str = include_str!("config.toml");
