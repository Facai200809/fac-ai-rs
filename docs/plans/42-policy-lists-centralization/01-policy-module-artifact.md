# 步骤 1：policy 模块骨架 + 产物扩展名白名单迁入

> 文件：`src/shared/mod.rs`、`src/shared/policy/mod.rs`、`src/shared/policy/artifact.rs`、`src/shared/schema/artifact.rs`、`src/agent/tool/builtin/data.rs`、`src/gateway/handler/business/media.rs`、`src/agent/loop_engine.rs`
> 依赖：无

---

## 目标

建立 `shared/policy` 共享叶子模块骨架；把产物扩展名白名单与判定函数从 `shared/schema/artifact.rs` 迁入 `policy::artifact`，并更新所有调用点，保证 schema 保持叶子（不引 policy）。

---

## 模块结构

```
src/shared/
├── mod.rs                          ← +pub mod policy;
└── policy/
    ├── mod.rs                      ← +pub mod artifact; +join_text 辅助
    └── artifact.rs                 ← +ALLOWED_ARTIFACT_EXTENSIONS + is_allowed_artifact_extension
```

---

## 核心定义

```rust
// shared/policy/mod.rs
//! 策略清单（白名单/黑名单）唯一事实源（ADR-043）。本模块为共享层叶子，零跨模块依赖。
pub mod artifact;

/// 把一组清单项拼成逗号分隔的人读文本（供 description 提示词使用）
pub fn join_list(items: &[&str]) -> String { { ... } }

// shared/policy/artifact.rs
//! 产物扩展名白名单（write_file 写入 + media 读取 + 产物检测共用，原 schema::artifact 迁入）
/// 产物类型白名单
pub const ALLOWED_ARTIFACT_EXTENSIONS: &[&str] = &["md", "json", "html", "ts", "tsx", "js", "svg", "pptx"];

/// 扩展名是否在白名单内（小写比对）
pub fn is_allowed_artifact_extension(path: &str) -> bool { { ... } }

// shared/schema/artifact.rs 变更后
// - 删除：pub const ALLOWED_ARTIFACT_EXTENSIONS、pub fn is_allowed_artifact_extension
// - 保留：ArtifactRule/MatchCondition/OutputConfig、resolve_workspace_path、is_safe_relative_path、
//         workspace_relative_path、file_suffix、format_file_size
// - 更新模块头注释（不再声称持有"类型白名单/is_allowed"，改为"路径工具 + DSL 规则 DTO"）
```

---

## 调用关系

```
policy::artifact::is_allowed_artifact_extension
   ▲            ▲            ▲
   │            │            │
 data.rs(写侧) media.rs(读侧) loop_engine.rs(产物检测)
```

调用点 import 改为 `use crate::shared::policy::artifact::is_allowed_artifact_extension;`（原为 `...::schema::artifact`）。`test/unit/artifact_path.rs` 的 import 与断言同步指向 policy。

---

## 设计要点

1. **为何整体迁出而非 schema 重导出**：`shared/schema` 是共享层叶子，禁止 `use crate::shared::policy::...`（叶子互依红线）。故把"判定函数+清单"一并搬到 policy，调用点改引 policy；schema 不再持有白名单语义，仅留 DTO 与无白名单依赖的路径工具。
2. **清单元素逐个校验**：迁移后允许集合必须与迁入前**完全一致**（md/json/html/ts/tsx/js/svg/pptx，大小写不敏感）。用 artifact_path.rs 既有白名单用例回归。
3. **`shared/policy` 保持叶子**：本模块不得出现 `use crate::shared::schema::...` 等任何同层引用，避免把叶子变非叶子。
4. **schema/artifact.rs 头注释同步**：原注释声明"共享类型白名单/判定"，迁出后如实改写，避免误导后续维护者。