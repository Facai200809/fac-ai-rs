# 步骤 03：工具注册集成

> 文件：`src/agent/tool/builtin/mod.rs`
> 依赖：[步骤 02](./02-web-structure-tool.md)（依赖 `WebStructureTool`）

---

## 目标

在 `builtin/mod.rs` 登记 `structure` 模块，并在 `register_builtin_tools` 中无条件注册 `web_structure`，使其随 agent 启动进入 `ToolRegistry`。

---

## 模块结构

```
src/agent/tool/builtin/
└── mod.rs    ← 本步骤修改（pub mod structure + register 一行 + 注册清单注释）
```

---

## 核心定义

### 1. 模块登记

在 `builtin/mod.rs` 的模块声明区追加：

```rust
/// 结构提取工具（web_structure）
pub mod structure;
```

### 2. 注册调用

在 `register_builtin_tools` 中「网络」区追加（与 `http_request` 相邻）：

```rust
// 网络
registry.register(Arc::new(http::HttpRequestTool::new()));

// 结构提取（web_structure，只读，无条件注册）
registry.register(Arc::new(structure::WebStructureTool::new()));
```

### 3. 注册清单注释同步

模块顶部注册清单注释表追加一行：

```
| `web_structure` | structure | ✓ | | |
```

---

## 调用关系

```
agent 启动
  └─ register_builtin_tools(registry, deno_path, db, search_api_key)
       ├─ registry.register(run_script)
       ├─ registry.register(read_data / write_data / ls_dir)
       ├─ registry.register(http_request)
       ├─ registry.register(web_structure)     ← 本步骤新增
       ├─ registry.register(web_search)（条件：search_api_key）
       ├─ registry.register(web_fetch)
       └─ ...
```

---

## 设计要点

1. **无条件注册**：`web_structure` 与 `web_fetch` 一样无外部依赖（不依赖 API key / DB），故无条件注册；不像 `web_search`（依赖 search-api-key）、`memory_*`（依赖 DB）、`activate_skill`（依赖 catalog）那样条件加载。

2. **只读、非终止**：`read_only = true`（步骤 02 已定）、`is_terminal = false`（默认），不改变 LoopEngine 的终止/挂起语义。

3. **注册位置紧随 `http_request`**：归类在「网络」区，保持工具注册顺序可读性；顺序不影响 `tool_specs()`（该函数按名称排序输出）。
