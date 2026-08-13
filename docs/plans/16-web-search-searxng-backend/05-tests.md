# 步骤 5：单元测试

> 文件：`src/test/unit/web_search.rs`、`src/test/unit/builtin_tools.rs`、`src/test/unit/config.rs`、`src/test/unit/agent_repl.rs`、`src/test/unit/mod.rs`
> 依赖：[步骤 1](./01-config-searxng-url.md)、[步骤 2](./02-web-search-tool.md)、[步骤 3](./03-registration.md)

---

## 目标

为 `format_search_results` 纯函数、配置解析、注册数量补充单元测试；并补齐 `AgentConfig` 新增字段导致的既有构造点编译适配。

---

## 模块结构

```
src/test/unit/
├── mod.rs              ← 登记 pub mod web_search
├── web_search.rs       ← format_search_results 单测（新建）
├── builtin_tools.rs    ← register_builtin_tools 4 参 + 12 个 + web_search 断言
├── config.rs           ← valid_config 补 searxng_url + 解析测试
└── agent_repl.rs       ← valid_config 补 searxng_url: None（编译必需）
```

---

## 核心定义（测试用例清单）

`web_search.rs`（新建）：

```
- format_search_results正常结果输出markdown
- format_search_results空results返回空列表提示
- format_search_results非法json返回错误
- format_search_results超limit截断条数
- format_search_results标题为空回退用url
```

`builtin_tools.rs`（修改）：

```
- register_builtin_tools注册内置工具：断言 len == 12，names 含 web_search
- 普通工具is_terminal默认false：新增 WebSearchTool 断言（可选）
```

`config.rs`（修改）：

```
- valid_config() 增加 searxng_url: None
- toml解析_searxng_url缺省为None
- toml解析_searxng_url_kebab_case映射正确（searxng-url → searxng_url）
```

`agent_repl.rs`（修改）：

```
- valid_config() 增加 searxng_url: None（AgentConfig 字面量补字段，否则编译失败）
```

---

## 调用关系

```
cargo test --lib
  └─ unit::web_search → web::search::format_search_results（pub(crate)）
  └─ unit::builtin_tools → register_builtin_tools / WebSearchTool
  └─ unit::config → AppConfig::from_toml_str（searxng-url 映射）
  └─ unit::agent_repl → AppConfig 字面量（编译适配）
```

---

## 设计要点

1. **测试归口 `src/test/unit/`**：`format_search_results` 是 `pub(crate)` 纯函数，测试通过 `crate::agent::tool::builtin::web::search::format_search_results` 访问；业务源码 `web/search.rs` 内不散落 `#[test]`（test-rule §1）。
2. **`mod.rs` 仅登记**：`unit/mod.rs` 追加 `pub mod web_search;`，不放测试函数（test-rule §2）。
3. **config 测试补齐向后兼容**：`valid_config()` 加 `searxng_url: None`，并验证 TOML 缺省 → `None`、显式 `searxng-url` → `Some` 两条路径。
4. **agent_repl.rs 是必改项**：`AgentConfig` 无 `derive(Default)`，`src/test/unit/agent_repl.rs` 第 47 行的完整字面量构造在新增字段后必须补 `searxng_url: None`，否则 `cargo check` 编译失败（与 config.rs 的 `valid_config()` 同理）。
