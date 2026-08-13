# Web Fetch Markdown 化、删除 Web Search、模块归并 实现计划

> **目标**：删除 `web_search` 占位工具；将 `web_fetch` 改造为「HTML → Markdown 格式压缩」（不裁剪、不折叠，上限 200KB，超限引导）；并将 `structure/` 更名 `web/`、`web_fetch` 并入 `web` 模块、删除 `search` 模块，实现 web 工具的复用归并。
>
> **验证命令**：`cargo build` + `cargo test --lib`

---

## 架构总览

```
src/agent/tool/builtin/
├── mod.rs          ← pub mod web（原 structure）；删 search_api_key 参数 + web_search 注册；删 pub mod search
├── web/            ← 原 structure/ 更名 + 扩展
│   ├── mod.rs      ← 模块入口：共享 fetch_html + SKIP_TAGS + direct_text；re-export WebStructureTool/WebFetchTool
│   ├── structure.rs ← WebStructureTool + html_to_structure（SimpleNode/signature/simplify/render）
│   ├── markdown.rs  ← html_to_markdown（render_node/render_children）
│   └── fetch.rs     ← WebFetchTool（Markdown + 200k 上限 + 超限提示）
├── script/ data.rs http.rs memory.rs control.rs
└── （删除 search.rs —— web_fetch 迁走 + web_search 删除后整体消失）

src/agent/mod.rs                ← 删 search_api_key 传参
src/shared/config/loader.rs     ← 删 search_api_key 字段
src/test/unit/markdown.rs       ← 新增 html_to_markdown 单测
src/test/unit/web_structure.rs  ← import 路径 structure::extractor → web::structure
src/test/unit/builtin_tools.rs  ← 删 web_search 测试 + 更新注册计数
src/test/unit/agent_repl.rs     ← 更新注册计数 + 删 search_api_key
src/test/unit/config.rs         ← 删 search_api_key 字面量
spec/agent-contract.md          ← §9 删 web_search + 更新计数；§11 删 search-api-key
```

### 最终文件结构

```
src/agent/tool/builtin/web/
├── mod.rs          ← SKIP_TAGS + direct_text + fetch_html（共享）；pub use WebStructureTool / WebFetchTool
├── structure.rs    ← WebStructureTool + html_to_structure（纯函数，含 SimpleNode/signature/simplify/render/truncate_chars）
├── markdown.rs     ← html_to_markdown（纯函数，复用 super::direct_text / super::SKIP_TAGS）
└── fetch.rs        ← WebFetchTool（复用 super::fetch_html + super::markdown::html_to_markdown）
```

---

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|:----:|------|---------|:----:|
| 01 | [01-consolidate-web-module.md](./01-consolidate-web-module.md) | structure/ 更名 web/ + 抽取共享 helper | 无 |
| 02 | [02-drop-web-search.md](./02-drop-web-search.md) | 删除 web_search（工具/注册/配置/调用处） | 无 |
| 03 | [03-html-to-markdown.md](./03-html-to-markdown.md) | web/markdown.rs：html_to_markdown 纯函数 | 01 |
| 04 | [04-web-fetch-migrate.md](./04-web-fetch-migrate.md) | web_fetch 迁入 web/ + 改造 + 删除 search 模块 | 01, 03 |
| 05 | [05-tests.md](./05-tests.md) | 单元测试 + 清理 web_search 相关测试 | 01-04 |
| 06 | [06-contract-verification.md](./06-contract-verification.md) | agent-contract.md §9/§11 同步 + 验收 | 01-05 |

---

## 依赖关系图

```
01-consolidate-web-module（structure/→web/ + 共享 helper）
    │
    ├──► 03-html-to-markdown（web/markdown.rs，复用 super::direct_text/SKIP_TAGS）
    │        │
    │        └──► 04-web-fetch-migrate（web/fetch.rs，复用 super::fetch_html + markdown）
    │                  │
02-drop-web-search（删除 web_search，可与 01/03 并行）
    │                  │
    └──────────► 05-tests（依赖 01-04）
                        │
                        └──► 06-contract-verification（汇聚验收）
```

> 步骤 01、02 无强依赖，可与 03 并行开发。步骤 04 依赖 01+03，步骤 05 依赖全部前置。

---

## 约定

- **依赖方向**：`agent → shared`（红线）；复用已引入的 `scraper`、`reqwest`，无新增内部跨层依赖
- **复用优先**：`web/mod.rs` 集中共享 `fetch_html` / `direct_text` / `SKIP_TAGS`，各子模块经 `super::` 复用（coding-rule §8）
- **注释语言**：中文 doc comment
- **测试归口**：纯函数测试放 `src/test/unit/`（test-rule §1）
