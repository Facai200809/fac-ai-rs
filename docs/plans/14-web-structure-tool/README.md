# Web Structure 结构提取工具实现计划

> **目标**：新增 Rust 内置工具 `web_structure`，将对话中产生的 `structure.ts`（Deno + cheerio）结构提取算法等价移植为 Rust（`scraper` 解析），补齐 PaE（Program-aided Extraction）「结构下行」第一环，与既有 `run_script`（代码下行 + 数据旁路）构成闭环。
>
> **验证命令**：`cargo build` + `cargo test --lib`

---

## 架构总览

本计划只新增一个内置工具，改动面集中在 `agent/tool/builtin/` 与测试/契约：

```
Cargo.toml                          ← 新增 scraper 依赖

src/agent/tool/builtin/
├── mod.rs                          ← pub mod structure + register_builtin_tools 注册 web_structure
└── structure/                      ← 新模块
    ├── mod.rs                      ← WebStructureTool（Tool trait：fetch + schema + 输出截断）
    └── extractor.rs                ← html_to_structure 纯函数 + SimpleNode + signature/simplify/render + 关键属性提取

src/test/unit/
├── mod.rs                          ← pub mod web_structure
└── web_structure.rs                ← 纯函数单测（折叠/截断/忽略标签/深度/空页）

spec/
└── agent-contract.md               ← §9 内置工具清单 + 注册计数同步
```

### 最终文件结构

```
src/agent/tool/builtin/structure/
├── mod.rs          ← WebStructureTool：Tool trait 实现（网络抓取 + 参数校验 + 输出截断）
└── extractor.rs    ← html_to_structure + SimpleNode + signature + simplify + render + 关键属性提取（纯函数核心，可脱离网络单测）
```

---

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|:----:|------|---------|:----:|
| 01 | [01-extractor-core.md](./01-extractor-core.md) | Cargo.toml 加 scraper + extractor.rs 纯函数核心 | 无 |
| 02 | [02-web-structure-tool.md](./02-web-structure-tool.md) | mod.rs WebStructureTool（Tool trait + fetch + 截断） | 01 |
| 03 | [03-registration.md](./03-registration.md) | builtin/mod.rs 登记 + register_builtin_tools 注册 | 02 |
| 04 | [04-tests.md](./04-tests.md) | src/test/unit/web_structure.rs 纯函数单测 | 01 |
| 05 | [05-contract-verification.md](./05-contract-verification.md) | agent-contract.md §9 同步 + 验收 | 01-04 |

---

## 依赖关系图

```
01-extractor-core（依赖 + 纯函数）
    │
    ├──► 02-web-structure-tool（Tool trait）
    │        │
    │        └──► 03-registration（注册集成）
    │
    └──► 04-tests（纯函数单测，可与 02/03 并行开发）
             │
             └──► 05-contract-verification（契约同步 + 汇聚验收）
```

> 步骤 04 只依赖 01（纯函数），可与 02/03 并行。步骤 05 依赖全部前置。

---

## 约定

- **依赖方向**：`agent → shared`（红线）；本工具仅引入外部 crate `scraper`，不新增内部跨层依赖
- **import 风格**：绝对路径 `use crate::agent::tool::{Tool, ToolContext}`
- **复用优先**：复用 `builtin::truncate_text`（字节截断）与 `reqwest::Client`（30s 超时）模式，不另造
- **注释语言**：中文 doc comment
- **测试归口**：纯函数测试放 `src/test/unit/`（test-rule §1）
