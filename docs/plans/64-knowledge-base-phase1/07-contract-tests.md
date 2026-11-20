# 07 契约同步、测试与自检

- `spec/`：api-contract（/kb 资源）、database-contract（4 表）、migration-contract（m20261118_000001）、agent-contract（kb_search + 三层门禁）。
- 测试归口 `src/test/`（新建 `kb_test.rs` 或既有测试文件追加）：
  - chunker：标题层级/heading_path、重叠、min_chars 并块、char 区间还原；
  - parser：规范化（BOM/\r\n/尾换行）、未知扩展名 fail-fast、注册表路由；
  - 门禁白名单纯函数（binding 过滤语义）。
- 检查 `AGENTS.md` 自检：`bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh`（含 cargo check）。
