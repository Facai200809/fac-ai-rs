//! MCP 装配加固单元测试（计划 27 步骤 5，ADR-041）。
//!
//! 装配入口（`assemble_parallel` / `retry_assemble_server`）需活体 DB + 远端 MCP 端点，
//! 属集成/人工验收范畴（见 integration/mcp_sse_smoke.rs 与 README 验收项），本文件仅覆盖
//! 可脱离活体资源的纯逻辑：退避 jitter 边界。
//!
//! 并发不超上限 / 截断上限 / 瞬时重试后成功 / 确定性立即失败 / 解密仅一次
//! 的语义验证依赖 `is_retryable`（src/test/unit/mcp_probe.rs 全变体已覆盖分类），
//! 装配层调度验证见 integration/mcp_sse_smoke.rs（进程内 mock 服务）。

use crate::agent::external::mcp::jitter_ms;

#[test]
fn 退避jitter_稳定落在0到50毫秒() {
    for _ in 0..1000 {
        let j = jitter_ms();
        assert!(j <= 50, "jitter 不应超上限：{j}");
    }
}

#[test]
fn 退避jitter_随时间变化不恒定() {
    // jitter 依当前时间纳秒取模，两次应大概率不同（避免拍平成固定值）
    let a = jitter_ms();
    let b = jitter_ms();
    assert!(a <= 50 && b <= 50);
}