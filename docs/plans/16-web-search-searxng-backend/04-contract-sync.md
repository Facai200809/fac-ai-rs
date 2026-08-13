# 步骤 4：契约同步（spec/agent-contract.md §9）

> 文件：`spec/agent-contract.md`
> 依赖：[步骤 3](./03-registration.md)

---

## 目标

同步「内置工具集」契约：新增 `web_search` 工具行，更新注册保证（签名 + 数量）。

---

## 核心定义（契约增量）

### 工具清单表（`web_fetch` 行之后新增一行）

```
| `web_search` | web | ✓ | | 调用自托管 SearXNG 元搜索 API（未配置后端时降级报错） |
```

### 注册保证

- `register_builtin_tools(registry, deno_path, db, searxng_url)` **MUST** 在 agent 启动时调用一次。
- 基础注册 12 个工具（含 `ls_dir`、`web_structure`、`web_fetch`、`web_search`）。
- `searxng_url` 为 `None` 时 `web_search` 仍注册，调用时降级报错（不阻断 agent 启动）。

---

## 设计要点

1. **`web_search` 模块列 = `web`**：与 `web_fetch` / `web_structure` 同归 `web/` 模块（延续 ADR-020 模块归并），不再新建 `search` 模块。
2. **注册保证去「无 web_search」**：ADR-020 的「无 web_search」描述被 ADR-021 部分取代，改为「含 web_search」。
