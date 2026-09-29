// selfcheck:ignore-coverage
// 纯 I/O 工具：复用 gateway 路由清单生成 OpenAPI 文档，无业务逻辑

use std::path::PathBuf;

use crate::shared::config::loader::AppConfig;

/// 生成 OpenAPI 文档（默认 YAML 格式，输出到 ./openapi.yaml）。
///
/// 复用 [`crate::gateway::router`] 的装配逻辑，保证生成的 spec 与运行时
/// Swagger UI 展示的内容完全一致——`full` 与 `open` 两个 profile 都走
/// 「同一份装配清单 → 同一份 OpenAPI 生成」，不各自手写。
///
/// 不启动 HTTP server、不连接 DB——纯静态生成，便于 CI 校验文档漂移。
///
/// # 参数
/// - `profile`：`full`（默认，内部全量接口）/ `open`（开放子集，`/open/v1` 前缀，
///   交付外部平台）。未知取值按 `full` 处理（保持与既有调用兼容）。
pub fn run(_cfg: &AppConfig, output: Option<PathBuf>, profile: &str) -> anyhow::Result<()> {
    let openapi = match profile {
        "open" => crate::gateway::router::build_openapi_open(),
        _ => crate::gateway::router::build_openapi(&crate::gateway::router::namespaces()),
    };

    let path = output.unwrap_or_else(|| PathBuf::from("openapi.yaml"));
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("yaml")
        .to_ascii_lowercase();

    let content = match ext.as_str() {
        "json" => serde_json::to_string_pretty(&openapi)?,
        _ => openapi.to_yaml().map_err(|e| anyhow::anyhow!(e))?,
    };

    std::fs::write(&path, content)?;
    println!("✓ OpenAPI spec written to {}", path.display());
    Ok(())
}
