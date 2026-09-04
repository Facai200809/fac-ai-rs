//! gateway media 路由测试——handler/business/media.rs（ADR-028 Q1 产物文件下载）。
//!
//! `get_media` handler 含 DB + 文件系统 IO（HTTP 集成范畴），此处覆盖纯逻辑
//! `mime_of`（扩展名 → MIME 静态映射）；路径越界与类型白名单判定已在
//! `artifact_path.rs` 覆盖（shared 路径工具，media 与 agent 工具共用同一套）。

use crate::gateway::handler::business::media::mime_of;

#[test]
fn mime_of_白名单扩展名映射正确() {
    assert_eq!(mime_of("data.md"), "text/markdown; charset=utf-8");
    assert_eq!(mime_of("data.json"), "application/json; charset=utf-8");
    assert_eq!(mime_of("index.html"), "text/html; charset=utf-8");
    assert_eq!(mime_of("script.ts"), "text/plain; charset=utf-8");
    assert_eq!(mime_of("component.tsx"), "text/plain; charset=utf-8");
    assert_eq!(mime_of("logo.svg"), "image/svg+xml");
    assert_eq!(
        mime_of("三角形面积-五年级数学课件.pptx"),
        "application/vnd.openxmlformats-officedocument.presentationml.presentation"
    );
}

#[test]
fn mime_of_大小写扩展名归一() {
    assert_eq!(mime_of("DATA.JSON"), "application/json; charset=utf-8");
    assert_eq!(mime_of("Logo.SVG"), "image/svg+xml");
}

#[test]
fn mime_of_未知扩展名回退octet_stream() {
    assert_eq!(mime_of("file.txt"), "application/octet-stream");
    assert_eq!(mime_of("file"), "application/octet-stream");
    assert_eq!(mime_of(""), "application/octet-stream");
}
