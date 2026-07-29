use thiserror::Error;

/// 全局错误类型
#[derive(Debug, Error)]
pub enum AppError {
    #[error("配置错误: {0}")]
    Config(String),

    #[error("数据库错误: {0}")]
    #[cfg(any(feature = "gateway", feature = "worker"))]
    Database(#[from] sea_orm::DbErr),

    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Other(String),
}

impl From<anyhow::Error> for AppError {
    fn from(err: anyhow::Error) -> Self {
        AppError::Other(err.to_string())
    }
}

pub type AppResult<T> = Result<T, AppError>;
