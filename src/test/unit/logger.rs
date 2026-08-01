//! `shared/logger` 模块单元测试（日志路径裁剪）。

use crate::shared::logger::logging::shorten_file_path;

#[test]
fn 第三方crate路径裁剪到crate名版本号() {
    let path = "/Users/rich/.cargo/registry/src/rsproxy.cn-e3de039b2554c837/sqlx-core-0.9.0/src/logger.rs";
    assert_eq!(shorten_file_path(path), "sqlx-core-0.9.0/src/logger.rs");
}

#[test]
fn 项目自身相对路径原样返回() {
    assert_eq!(shorten_file_path("src/main.rs"), "src/main.rs");
    assert_eq!(
        shorten_file_path("src/shared/db/connector.rs"),
        "src/shared/db/connector.rs"
    );
}

#[test]
fn 无src段的路径原样返回() {
    assert_eq!(shorten_file_path("lib.rs"), "lib.rs");
}
