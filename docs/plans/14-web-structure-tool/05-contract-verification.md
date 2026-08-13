# 步骤 05：契约同步与验收

> 文件：`spec/agent-contract.md`
> 依赖：[步骤 01](./01-extractor-core.md)～[步骤 04](./04-tests.md)

---

## 目标

同步 `agent-contract.md` §9「内置工具集」的行为契约（新增工具 + 注册计数），并完成全量编译与测试验收。

---

## 核心定义

### 1. §9 工具清单表 — 追加一行

在 `web_fetch` 行之后追加：

```markdown
| `web_structure` | structure | ✓ | | 抓取 URL 返回 DOM 结构摘要（Markdown），不返回正文 |
```

### 2. §9 注册保证 — 更新计数

将：

```markdown
- 基础注册 10 个工具（含 `ls_dir`）；`web_search` 仅在配置 `search_api_key` 时注册（配置后共 11 个）。
```

改为：

```markdown
- 基础注册 11 个工具（含 `ls_dir`、`web_structure`）；`web_search` 仅在配置 `search_api_key` 时注册（配置后共 12 个）。
```

---

## 验收清单

```bash
# 1. 编译通过
cargo build

# 2. 全量单元测试通过（含新增 web_structure 测试）
cargo test --lib

# 3. 依赖方向自检（应无输出）
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/
grep -rn -E "use crate::shared::(config|schema|logger)::" src/shared/config/ src/shared/schema/ src/shared/logger/

# 4. 无临时 debug 残留（应无输出）
grep -rn -E "dbg!|println!\(.*debug|todo!\(" src/test/unit/web_structure.rs src/agent/tool/builtin/structure/

# 5. 契约索引自检（decisions 全登记，应无输出）
ls decisions/*.md | grep -v TEMPLATE | grep -v README | while read f; do grep -q "$(basename $f)" decisions/README.md || echo "未登记索引: $f"; done
```

---

## 设计要点

1. **契约同步是红线（coding-rule §12）**：新增内置工具改变 `agent-contract.md` §9 的工具清单与注册计数，属行为变化且依据 ADR-019（明确决策），故直接更新契约，无需询问用户。

2. **只改 §9，不动其它契约**：`web_structure` 无新表、无新 API 端点、无迁移、无认证改动，故 `database/api/auth/migration-contract.md` 均不需更新。

3. **验收用 `cargo test --lib`**：本工具测试为纯函数单测（步骤 04），落在 `src/test/unit/`（lib test），`--lib` 即可覆盖；抓取分支靠 `cargo build` + 手工 `mas agent run` 验证。
