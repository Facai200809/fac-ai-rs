# 实现计划：策略清单（白名单/黑名单）集中托管（ADR-043）

> 目标：把所有白名单/黑名单策略清单收拢到新增共享叶子模块 `src/shared/policy/`，作为唯一事实源；保持硬编码；合并重复清单；凡进入工具 description（提示词）的清单改为从 policy 拼接生成。
> 验证：`cargo check` 无错误；`cargo test` 全绿；`cargo clippy` 无新增告警；`facai-selfcheck` 通过。

---

## 架构总览

最终文件结构（新增部分用 `+` 标注）：

```
src/shared/
├── mod.rs                          ← +pub mod policy;（登记）
├── policy/                         ← +新共享叶子模块（零跨模块依赖）
│   ├── mod.rs                      ← +子模块登记 + 提示词渲染辅助 join_list
│   ├── artifact.rs                 ← +产物扩展名白名单 + is_allowed_artifact_extension
│   ├── script.rs                   ← +Deno/Python 脚本类型扩展名白名单
│   ├── dependency.rs               ← +Deno 依赖白名单（含提示词表）
│   ├── python.rs                   ← +Python 禁模块黑名单 + 预装库白名单（含提示词表）
│   ├── skill_import.rs             ← +技能上传扩展名去重合并 + 压缩包跳过黑名单
│   └── skill_script.rs             ← +run_skill_script 命令路由白名单
├── schema/
│   └── artifact.rs                 ← -移除 ALLOWED_ARTIFACT_EXTENSIONS / is_allowed_artifact_extension（保留 DTO + 路径工具）
├── agent/tool/builtin/
│   ├── script/
│   │   ├── allowlist.rs            ← -删除（迁往 policy::dependency）
│   │   ├── validator.rs            ← -本地扩展名常量（改引 policy::script）
│   │   └── mod.rs                  ← -描述拼接（改引 policy）+ 依赖白名单重导出改路径
│   └── python/
│       ├── script_policy.rs        ← 保留为薄适配/或删除，PythonScriptPolicy 主定义迁 policy::python
│       ├── validator.rs            ← -本地 .py 常量（改引 policy::script）
│       └── mod.rs                  ← -描述拼接（改引 policy::python）
├── agent/external/skill/skill_script.rs ← -命令路由白名单（改引 policy::skill_script）
├── gateway/handler/business/skill.rs    ← -本地扩展名白名单（改引 policy::skill_import）
├── worker/skill_import.rs               ← -本地扩展名白名单 + 跳过黑名单（改引 policy::skill_import）
└── test/unit/                     ← 更新若干 import 路径断言；integration/mod.rs 登记
```

职责一览：

| 文件 | 职责 |
|------|------|
| `shared/policy/artifact.rs` | 产物扩展名白名单 + `is_allowed_artifact_extension`（write_file/media/产物检测共用） |
| `shared/policy/script.rs` | Deno `.ts/.tsx/.js`、Python `.py` 脚本扩展名白名单 |
| `shared/policy/dependency.rs` | `DependencyAllowlist`（Deno 依赖前缀白名单）+ `DENO_ALLOWLIST_TABLE`（前缀+中文标注，供提示词） |
| `shared/policy/python.rs` | `PythonScriptPolicy`（禁模块+禁 API 黑名单）+ Python 预装库白名单（供提示词） |
| `shared/policy/skill_import.rs` | 技能上传扩展名白名单（gateway+worker 合并去重）+ 压缩包跳过黑名单 |
| `shared/policy/skill_script.rs` | `run_skill_script` 命令路由（py/sh/swift→uv/python3/bash/swift） |

---

## 步骤索引表

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| [01](./01-policy-module-artifact.md) | `shared/mod.rs`、`policy/mod.rs`、`policy/artifact.rs`、`schema/artifact.rs`、`data.rs`、`media.rs`、`loop_engine.rs` | policy 模块骨架 + 产物扩展名白名单迁入、schema 解耦 | 无 |
| [02](./02-script-type-whitelists.md) | `policy/script.rs`、`script/validator.rs`、`python/validator.rs` | Deno/Python 脚本类型扩展名白名单下沉 | 01 |
| [03](./03-deno-dependency-whitelist.md) | `policy/dependency.rs`、`script/allowlist.rs`(删)、`script/mod.rs`、`script/validator.rs` | Deno 依赖白名单下沉 + 提示词表 | 01 |
| [04](./04-python-policy.md) | `policy/python.rs`、`python/script_policy.rs`、`python/mod.rs`、`python/validator.rs` | Python 禁模块黑名单 + 预装库白名单下沉 | 01, 02 |
| [05](./05-skill-import-dedup.md) | `policy/skill_import.rs`、`policy/skill_script.rs`、`gateway/.../skill.rs`、`worker/skill_import.rs`、`skill_script.rs` | 技能上传扩展名去重合并 + 跳过黑名单 + 命令路由下沉 | 01 |
| [06](./06-prompt-splicing.md) | `script/mod.rs`、`python/mod.rs`、`external/skill/skill_script.rs` | description 从 policy 清单拼接生成（允许补齐更全） | 03, 04, 05 |
| [07](./07-contract-acceptance.md) | `ARCHITECTURE.md`、`test/unit/`、`integration/mod.rs` | 架构登记 policy 叶子 + 测试归口 + 全量验证 | 01~06 |

---

## 依赖关系图

```
01-policy骨架+artifact
   │
   ├──▶ 02-script类型白名单
   │        │
   │        └──▶ 04-python策略（需 02 的 .py 常量）
   ├──▶ 03-deno依赖白名单
   │        │
   │        └──▶ 06-提示词拼接（依赖 03/04）
   ├──▶ 05-skill_import去重+命令路由
   └──▶ (01~06) ──▶ 07-收口+验证
```

- 02 / 03 / 05 彼此无强依赖，可在 01 落地后**并行**开发。
- 06 依赖 03、04（提示词表就位）。
- 07 收口依赖全部前置。

---

## 约定

- **依赖方向**：`shared/policy/` 是共享层**叶子**（零跨模块依赖，类似 `schema`/`logger`/`auth`）。应用层（agent/gateway/worker）→ `shared::policy` 合法。`shared/schema` 不得引用 `shared/policy`（叶子互依红线）——故产物白名单判定函数整体迁出 schema，采用"函数搬迁移位"而非"schema 重导出"。
- **保持硬编码**：清单一律为 Rust 常量/字面量，不引入配置/DB。`deploy.sh` 的 `PY_WHITELIST_PKGS`（bash）与本计划 Rust 侧清单同值，但跨语言无法共享，保留原处并在 04 显著标注一致风险。
- **import 规范**：跨模块绝对路径 `use crate::shared::policy::...`。
- **命名**：类型沿用项目风格；清单常量 `SCREAMING_SNAKE_CASE`；中文注释。
- **注释语言**：中文。
- **复用优先**：只搬移既有实现（同值、同行为），**不新建平行类型**。`Tool`/`ToolContext`/`ToolResult`/路径工具一律复用。
- **不替身**：只定义接口与调用链，函数体用 `{ ... }` 占位。
- **行为契约**：本次是纯重构（清单值不变、仅改寄存位置与 import 路径），`spec/` 无行为变化，无需改契约；如 selfcheck 提示契约同步，确认无语义变化即可放行。

---

## 关键设计决策摘要

1. **`shared/policy` 建为共享层叶子**（ADR-043）：作为唯一事实源，应用层各工具 `use crate::shared::policy::...`。返工成本低、回报是单点审阅 + 防复制漂移。
2. **schema 不引用 policy（红线）**：产物扩展名白名单连同 `is_allowed_artifact_extension` 一并迁出 `schema/artifact.rs`，避免叶子互依。调用点直接改引 `shared::policy::artifact`。
3. **移而不删、重导出保兼容**：`DependencyAllowlist`、`PythonScriptPolicy` 主定义迁 policy，原 agent 模块以 `pub use crate::shared::policy::...` 重导出，既有测试 import 路径不变、行为不变。
4. **提示词单源**：把"进入 description 的人读清单"也定义进 policy（如 `DENO_ALLOWLIST_TABLE`、Python 预装库表），description 由此拼接，与运行时判定同源，杜绝"清单改了提示词没改"。
5. **去重**：gateway `skill.rs` 与 worker `skill_import.rs` 两份内容一致的扩展名白名单合并为 policy 中一份 `SKILL_IMPORT_EXTENSIONS`。

---

## 验收

- `cargo check` 无错误；`cargo test` 全绿；`cargo clippy` 无新增告警；`facai-selfcheck` 通过。
- `tests` 覆盖：产物白名单放行/拒绝集合（原 artifact_path 白名单用例）、Deno/Python 脚本扩展名校验、Deno 依赖放行（pptxgenjs 等）、Python 禁模块拦截、技能上传扩展名（合并后仍校验原集合）、跳过黑名单（`__MACOSX/*`、`._*`）。
- 无任何 `*.rs` 仍在本地重复声明已被 policy 收拢的清单常量（自检命令确认，见 07）。
- description 可证明由 policy 拼接：改动 policy 清单后 description 随之变化（07 提供检查命令/单测）。