# 步骤 06：契约同步与验收

> 文件：`spec/agent-contract.md`
> 依赖：[步骤 01](./01-consolidate-web-module.md)～[步骤 05](./05-tests.md)

---

## 目标

同步 `agent-contract.md` §9「内置工具集」与 §11「配置依赖」的行为契约（删除 `web_search` 与 `search-api-key`、更新注册计数、模块归并后工具模块名由 `search` 变 `web`），并完成编译与测试验收。

---

## 核心定义

### 1. §9 工具清单表 — 删除 web_search 行

删除：

```markdown
| `web_search` | search | ✓ | | 仅配置 `search-api-key` 时注册（未配置不加载） |
```

`web_fetch` 行模块列由 `search` 改为 `web`：

```markdown
| `web_fetch` | web | ✓ | | HTML → Markdown 压缩（200KB 上限，超限引导） |
```

`web_structure` 行模块列由 `structure` 改为 `web`：

```markdown
| `web_structure` | web | ✓ | | 抓取 URL 返回 DOM 结构摘要（Markdown），不返回正文 |
```

### 2. §9 注册保证 — 更新

将：

```markdown
- `register_builtin_tools(registry, deno_path, db, search_api_key)` **MUST** 在 agent 启动时调用一次。
- 基础注册 11 个工具（含 `ls_dir`、`web_structure`）；`web_search` 仅在配置 `search_api_key` 时注册（配置后共 12 个）。
```

改为：

```markdown
- `register_builtin_tools(registry, deno_path, db)` **MUST** 在 agent 启动时调用一次。
- 基础注册 11 个工具（含 `ls_dir`、`web_structure`、`web_fetch`；无 `web_search`）。
```

### 3. §11 配置依赖 — 删除 search-api-key 行

删除：

```markdown
| `search-api-key` | Option&lt;String&gt; | 搜索服务 API key（未配置则不注册 `web_search` 工具） |
```

---

## 验收清单

```bash
# 1. 编译通过
cargo build

# 2. 全量单元测试通过（含新增 markdown 测试）
cargo test --lib

# 3. 依赖方向自检（应无输出）
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/

# 4. 无残留 web_search / search_api_key 代码引用（应无输出）
grep -rn "web_search\|WebSearchTool\|search_api_key\|search-api-key" src/ spec/ || true

# 5. 无残留旧模块路径（应无输出）
grep -rn "builtin::structure\|builtin::search" src/ || true
```

> 注：`src/test/tmp/`、`src/test/integration/`、`src/test/unit/` 中作为**字符串 fixture** 的 `"web_search"`（如 checkpoint、sse_bridge、repl_stream、agent_store 等）不引用被删符号、不影响编译，无需改动；验收仅确认无代码级残留引用。

---

## 设计要点

1. **契约同步是红线（coding-rule §12）**：删除内置工具与配置项、模块归并（`structure`/`search` → `web`）改变 `agent-contract.md` §9/§11 行为，依据 ADR-020（明确决策）直接更新，无需询问用户。

2. **注册计数变化精确**：`web_search` 是唯一条件注册工具，删除后 `register_builtin_tools` 变为固定 11 个（无条件分支），故「配置后共 12 个」表述整体删除。

3. **模块列同步更名**：`web_structure` 由 `structure` → `web`，`web_fetch` 由 `search` → `web`，与步骤 01/04 的模块归并一致。

4. **验收用 `cargo test --lib`**：`html_to_markdown` 为纯函数单测，抓取分支靠 `cargo build` + 手工验证兜底。
