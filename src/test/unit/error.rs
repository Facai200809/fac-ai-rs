//! `shared::trace::error` 模块单元测试。
//!
//! 聚焦：
//! - `AppError` 各变体的 `Display` 格式化输出
//! - `From<anyhow::Error>` 自动转换
//! - `AppResult` 类型别名正确传播

use crate::shared::trace::error::{AppError, AppResult};

#[test]
fn apperror_config变体_display格式() {
    let err = AppError::Config("缺少字段".into());
    assert_eq!(err.to_string(), "配置错误: 缺少字段");
}

#[test]
fn apperror_other变体_display格式() {
    let err = AppError::Other("something wrong".into());
    assert_eq!(err.to_string(), "something wrong");
}

#[test]
fn apperror_io变体_display格式() {
    let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file missing");
    let err = AppError::from(io_err);
    assert!(err.to_string().contains("file missing"));
}

#[test]
fn apperror_从anyhow转换() {
    let anyhow_err = anyhow::anyhow!("custom error message");
    let app_err = AppError::from(anyhow_err);
    assert!(matches!(app_err, AppError::Other(_)));
    assert!(app_err.to_string().contains("custom error message"));
}

#[test]
fn appresult_ok变体正常传播() {
    fn sample() -> AppResult<i32> {
        Ok(42)
    }
    assert_eq!(sample().unwrap(), 42);
}

#[test]
fn appresult_err变体正确传播() {
    fn sample() -> AppResult<i32> {
        Err(AppError::Config("bad value".into()))
    }
    let result = sample();
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("bad value"));
}

#[test]
fn apperror_question运算符传播() {
    fn inner() -> AppResult<()> {
        Err(AppError::Other("from inner".into()))
    }
    fn outer() -> AppResult<()> {
        inner()?;
        Ok(())
    }
    let result = outer();
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("from inner"));
}
