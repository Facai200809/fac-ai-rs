# 步骤 02：删除 web_search 工具与配置

> 文件：`src/agent/tool/builtin/search.rs`、`src/agent/tool/builtin/mod.rs`、`src/agent/mod.rs`、`src/shared/config/loader.rs`
> 依赖：无

---

## 目标

删除 `web_search` 占位工具的全链路：`WebSearchTool` 实现、`register_builtin_tools` 的 `search_api_key` 参数与条件注册、`agent/mod.rs` 调用处传参、`AgentConfig.search_api_key` 配置字段。

> 注：本步骤 `search.rs` 仍保留 `web_fetch`（其在步骤 04 迁入 `web/` 后，`search.rs` 才整体删除）。

---

## 模块结构

```
src/agent/tool/builtin/
├── search.rs       ← 删除 WebSearchTool（含 struct/impl/Tool 实现），保留 WebFetchTool
└── mod.rs          ← 删除 search_api_key 参数 + 条件注册 + 注册清单注释

src/agent/mod.rs            ← 删除 register_builtin_tools 调用处的 search_api_key 传参
src/shared/config/loader.rs ← 删除 AgentConfig.search_api_key 字段
```

---

## 核心定义

### 1. search.rs — 删除 WebSearchTool

删除以下内容：

```rust
// ── WebSearchTool ──（整块删除）
pub struct WebSearchTool { ... }
impl WebSearchTool { ... }
impl Default for WebSearchTool { ... }
#[async_trait::async_trait] impl Tool for WebSearchTool { ... }
```

更新模块头注释为「网页抓取工具（web_fetch）」（步骤 04 该文件删除）。

### 2. builtin/mod.rs — 删除 search_api_key 参数与条件注册

```rust
// 修改前
pub fn register_builtin_tools(
    registry: &mut ToolRegistry,
    deno_path: &Path,
    db: Option<DatabaseConnection>,
    search_api_key: Option<&str>,
) { ... }

// 修改后
pub fn register_builtin_tools(
    registry: &mut ToolRegistry,
    deno_path: &Path,
    db: Option<DatabaseConnection>,
) { ... }
```

删除条件注册块：

```rust
// 检索：web_search 仅在配置了搜索 API key 时加载
if let Some(key) = search_api_key {
    registry.register(Arc::new(search::WebSearchTool::with_api_key(key.to_string())));
}
```

同步更新模块头注释、`search_api_key` 文档说明、注册清单注释（删除 `web_search` 行）。

### 3. agent/mod.rs — 删除调用处传参

将 `register_builtin_tools(...)` 调用处的 `search_api_key` 实参删除（原为 `cfg.agent.search_api_key.as_deref()`）。

### 4. loader.rs — 删除配置字段

删除 `AgentConfig` 中的：

```rust
/// 搜索服务 API key（未配置则不注册 web_search 工具，避免模型调用报错）
#[serde(
    rename = "search-api-key",
    skip_serializing_if = "Option::is_none",
    default
)]
pub search_api_key: Option<String>,
```

---

## 调用关系

```
agent 启动
  └─ register_builtin_tools(registry, deno_path, db)   ← 去掉 search_api_key
       ├─ registry.register(run_script / data / http / web::WebStructureTool / search::WebFetchTool / memory / control)
       └─ （不再注册 web_search）
```

---

## 设计要点

1. **删除而非保留占位**：`web_search` 从未实现（`call()` 返回「搜索功能待集成」），保留会误导 LLM 调用不可用能力，且需维护无意义配置（ADR-020 决策 1）。

2. **`search-api-key` 配置三处联动**：`loader.rs` 字段、`agent/mod.rs` 调用处、`register_builtin_tools` 参数——三处必须同步删除（coding-rule §6）。`config.example.toml` 无此字段（无需改）；本地 gitignored `config.toml` 含注释行，不在提交范围。

3. **未来搜索走 MCP 扩展层**：项目已有 MCP 工具接入（ADR-009），确有搜索需求时接入现成搜索 MCP，无需内置占位（ADR-020 理由 1）。

4. **测试同步清理**：删除 `builtin_tools.rs` 中 `web_search` 相关测试与 `WebSearchTool` import；`agent_repl.rs`/`config.rs` 中 `search_api_key: None` 字面量一并删除——详见步骤 05。
