# 步骤 7：契约/架构收口 + 测试归口 + 全量验证

> 文件：`ARCHITECTURE.md`、`src/test/unit/`、`src/test/integration/mod.rs`
> 依赖：步骤 1~6（全部前置）

---

## 目标

把 `shared/policy` 登记进架构（叶子模块）、更新红线自检命令；确保所有被收拢的清单不再有本地重复副本；完成后跑全量校验。

---

## 核心定义

```text
ARCHITECTURE.md §2 共享层表格新增一行：
  | policy/  | 策略清单（白名单/黑名单）唯一事实源，零跨模块依赖 | 叶子 |

ARCHITECTURE.md §3.1 依赖白名单新增：
  shared::policy → （无）
（shared/policy 与 schema/logger/auth 同级叶子，不依赖 shared 内任何其他模块）

ARCHITECTURE.md §5 变更记录追加：
  | 2026-09-09 | 登记 shared/policy 叶子模块（ADR-043）：策略清单集中托管 |

ARCHITECTURE.md §3.3 自检命令（叶子互依）补充 policy：
  grep -rn -E "use crate::shared::(config|schema|logger|auth|policy)::" src/shared/policy/  （应无输出）
```

```text
新增自检（确认无本地重复清单）：
  # 产物扩展名：仅 shared/policy/artifact.rs 一处定义
  grep -rn "ALLOWED_ARTIFACT_EXTENSIONS\|ALLOWED_WRITE_EXTENSIONS" src/ --include=*.rs
  # 脚本扩展名：deno=policy/script，python 无本地 ALLOWED_SCRIPT_EXTENSIONS
  grep -rn "ALLOWED_SCRIPT_EXTENSIONS" src/ --include=*.rs
  # Python 禁模块：仅 policy/python.rs
  grep -rn "forbidden_imports\|forbidden_patterns" src/ --include=*.rs
  # 技能上传扩展名：仅 policy/skill_import.rs 一份
  grep -rn "ALLOWED_EXTENSIONS\|SKILL_IMPORT_EXTENSIONS" src/gateway/handler/business/skill.rs src/worker/skill_import.rs
  # 命令路由：仅 policy/skill_script.rs
  grep -rn "ALLOWED_PROGRAMS\|EXTENSION_ROUTE" src/ --include=*.rs
```

```text
测试归口：
- src/test/integration/mod.rs：本次若新增耗时集成用例须登记；纯单元用例沿用既有文件归口。
- 既有用例调整 import 来源后保持断言不变：
    test/unit/artifact_path.rs    → is_allowed_artifact_extension 来自 shared::policy::artifact
    test/unit/script_runtime.rs   → DependencyAllowlist 经 script/mod.rs 重导出（无需改 import）
    test/unit/python_tool.rs      → PythonScriptPolicy 经 python/mod.rs 重导出（无需改 import）
    test/unit/skill_script.rs / skill_import.rs → 命令路由/扩展名/跳过黑名单用例回归
```

---

## 设计要点

1. **架构文档是硬约束**：新增叶子模块必须同步 `ARCHITECTURE.md`（§2 表格、§3.1 白名单、§3.3 自检命令、§5 变更记录），否则违反"变更本规则须登记"红线。
2. **自检命令兜底防回弹**：用 grep 确认被收拢的清单无本地重复副本，防止后续有人绕过 policy 重新硬编码。
3. **单元测试 import 大多数无需改**：`DependencyAllowlist`/`PythonScriptPolicy` 走 agent 模块重导出，改动面最小；仅 artifact 判定函数涉 import 路径变更。

---

## 验收（全量）

1. `cargo check` 无错误。
2. `cargo test` 全绿（含既有 artifact / script / python / skill 用例）。
3. `cargo clippy` 无新增告警。
4. 上述自检命令应无输出（除 policy 内定义处）。
5. `facai-selfcheck` 通过；如提示契约同步 WARN，确认无语义变化（清单值不变、纯重构）即可判定通过。
6. 手动/单测证明提示词同源：修改 `policy` 清单后，`script_tool_description()`/`python_tool_description()` 输出随之变化。