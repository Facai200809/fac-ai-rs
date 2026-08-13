# 计划 16：重新引入 Web Search（SearXNG 后端）

> 依据 ADR-021：重新引入 `web_search` 内置工具，后端接自托管 SearXNG 元搜索引擎。

## 目标

新增 Rust 内置工具 `web_search`，调用自建 SearXNG 的 JSON API 恢复联网搜索能力，与既有 `web_fetch` / `web_structure` / `run_script` 构成完整「找 → 读 → 看结构 → 爬」链路。

**验证命令**：`cargo check` 通过；`cargo test --lib` 全绿（含新增 web_search / config / builtin_tools 用例）。

## 架构总览

```
src/
├── shared/config/
│   ├── loader.rs               ← AgentConfig 新增 searxng_url: Option<String>
│   └── config.example.toml     ← 新增 searxng-url 注释示例
├── agent/
│   ├── mod.rs                  ← build_registry 传 cfg.agent.searxng_url
│   └── tool/builtin/
│       ├── mod.rs              ← register_builtin_tools 加 searxng_url 参数
│       └── web/
│           ├── mod.rs          ← 登记 search 子模块 + pub use WebSearchTool
│           └── search.rs       ← WebSearchTool + format_search_results 纯函数
├── test/unit/
│   ├── mod.rs                  ← 登记 pub mod web_search
│   ├── web_search.rs           ← format_search_results 单测
│   ├── builtin_tools.rs        ← 注册数量 11→12 + web_search 断言
│   └── config.rs               ← searxng_url 解析测试
spec/
└── agent-contract.md           ← §9 工具清单 + 注册保证更新
```

## 步骤索引

| 步骤 | 文件 | 内容 | 依赖 |
|------|------|------|------|
| 01 | 01-config-searxng-url.md | 配置新增 searxng-url | — |
| 02 | 02-web-search-tool.md | web_search 工具核心 + 结果格式化 | 01 |
| 03 | 03-registration.md | 模块登记 + 注册接线 | 01, 02 |
| 04 | 04-contract-sync.md | spec/agent-contract.md §9 同步 | 03 |
| 05 | 05-tests.md | 单测（web_search/config/builtin_tools） | 01, 02, 03 |
| 06 | 06-verify.md | 编译 + 测试 + 自检验证 | 全部 |

## 依赖关系图

```
01-config ──┬─→ 02-web-search-tool ──→ 03-registration ──┬─→ 04-contract-sync
            │                                             │
            └─────────────────────────────────────────────┴─→ 05-tests
                                                                  │
                                                                  v
                                                             06-verify
```

（04 契约同步与 05 测试可并行，均依赖 03。）

## 约定

- 依赖方向：`agent → shared`，`web/search.rs` 复用同模块 `super::{fetch_html, new_client}`。
- import 绝对路径；注释中文；常量 UPPER_SNAKE_CASE。
- 测试归口 `src/test/unit/`，函数中文命名，`mod.rs` 仅登记。
- 复用优先：复用 `new_client`（30s 超时）与 `fetch_html`（协议校验 + 5MB 上限）。
