# 步骤 3：模块登记与注册接线

> 文件：`src/agent/tool/builtin/web/mod.rs`、`src/agent/tool/builtin/mod.rs`、`src/agent/mod.rs`
> 依赖：[步骤 1](./01-config-searxng-url.md)、[步骤 2](./02-web-search-tool.md)

---

## 目标

把 `WebSearchTool` 接入工具注册表：web 模块登记、`register_builtin_tools` 加 `searxng_url` 参数、`build_registry` 从配置传入。

---

## 模块结构

```
src/agent/tool/builtin/
├── mod.rs              ← register_builtin_tools 签名 + 注册 WebSearchTool
└── web/mod.rs          ← pub(crate) mod search + pub use WebSearchTool
src/agent/mod.rs        ← build_registry 传 cfg.agent.searxng_url.clone()
```

---

## 核心定义

`web/mod.rs`：

```rust
pub(crate) mod search;
pub use search::WebSearchTool;
```

`builtin/mod.rs`：

```rust
pub fn register_builtin_tools(
    registry: &mut ToolRegistry,
    deno_path: &Path,
    db: Option<DatabaseConnection>,
    searxng_url: Option<String>,        // 新增第 4 参
) {
    // ... 既有注册 ...
    registry.register(Arc::new(web::WebSearchTool::new(searxng_url)));
    // ... 后续注册 ...
}
```

`agent/mod.rs`：

```rust
fn build_registry(cfg: &AppConfig, db: Option<DatabaseConnection>) -> tool::ToolRegistry {
    let mut registry = tool::ToolRegistry::new();
    let deno_path = PathBuf::from(&cfg.agent.deno_path);
    tool::builtin::register_builtin_tools(
        &mut registry,
        &deno_path,
        db,
        cfg.agent.searxng_url.clone(),
    );
    registry
}
```

---

## 调用关系

```
build_registry(cfg, db)
  └─ cfg.agent.searxng_url ──→ register_builtin_tools(registry, deno_path, db, searxng_url)
                                  └─ web::WebSearchTool::new(searxng_url)
```

---

## 设计要点

1. **始终注册（非条件注册）**：保持注册表确定性——无论是否配置 SearXNG 都注册 `web_search`（共 12 个内置工具），未配置时由工具内部降级报错。避免「注册数量随配置波动」破坏测试与契约的稳定性。
2. **参数经配置注入而非工具自行读文件**：遵守 coding-rule §6「业务模块只接收已校验的 &AppConfig 或其子结构」，`searxng_url` 从 `build_registry` 传入，工具不触碰文件系统读配置。
3. **`searxng_url` 放 `[agent]` 段**：搜索后端是 agent 运行时能力，与 `deno_path`、`workspace` 同级，语义归属清晰。
