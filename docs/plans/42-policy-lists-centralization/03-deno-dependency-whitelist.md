# 步骤 3：Deno 依赖白名单下沉 + 提示词表

> 文件：`src/shared/policy/dependency.rs`、`src/agent/tool/builtin/script/allowlist.rs`(删除)、`src/agent/tool/builtin/script/mod.rs`、`src/agent/tool/builtin/script/validator.rs`
> 依赖：[步骤 1](./01-policy-module-artifact.md)

---

## 目标

把 `DependencyAllowlist`（Deno 三方库/标准库/本地相对导入白名单）从 `agent/tool/builtin/script/allowlist.rs` 下沉到 `policy::dependency`；同时为"进入提示词的库清单"建立单一来源表 `DENO_ALLOWLIST_TABLE`。

---

## 模块结构

```
src/shared/policy/
├── mod.rs              ← +pub mod dependency;
└── dependency.rs       ← +DependencyAllowlist + DENO_ALLOWLIST_TABLE
```

---

## 核心定义

```rust
// shared/policy/dependency.rs
//! Deno 脚本依赖白名单（allowlist.rs 迁入）——允许 import 的模块前缀/精确名
/// 人读标注表（前缀, 中文说明）——作为 npm:* 白名单的**唯一事实源**，兼用于提示词拼接
pub const DENO_ALLOWLIST_TABLE: &[(&str, &str)] = &[
    ("npm:pptxgenjs",  "PPTX 生成"),
    ("npm:sheetjs",    "Excel 读写"),
    ("npm:exceljs",    "Excel 读写"),
    ("npm:csv-parse",  "CSV 解析"),
    ("npm:csv-stringify", "CSV 生成"),
    ("npm:date-fns",   "日期处理"),
    ("npm:node-forge", "加密/证书"),
    ("npm:linkedom",   "HTML/XML 解析"),
    ("npm:cheerio",    "HTML/XML 解析"),
];

/// 非 npm 前缀（本地相对导入 / 标准库 / Node 内置），仅参与运行时判定，不参与提示词表述
const STATIC_PREFIXES: &[&str] = &["./", "jsr:@std/", "node:"];

/// 依赖白名单（由 DENO_ALLOWLIST_TABLE 的 name + STATIC_PREFIXES 构造，单一来源）
pub struct DependencyAllowlist {
    allowed: std::collections::HashSet<String>,
}
impl DependencyAllowlist {
    pub fn new() -> Self { { /* 由 DENO_ALLOWLIST_TABLE 与 STATIC_PREFIXES 构造 HashSet */ } }
    pub fn is_allowed(&self, import_path: &str) -> bool { { ... } }
}
impl Default for DependencyAllowlist { fn default() -> Self { Self::new() } }

// agent/tool/builtin/script/mod.rs（变更）
// - 删除：mod allowlist; + pub use allowlist::DependencyAllowlist;
// - 改为：pub use crate::shared::policy::dependency::DependencyAllowlist;（保持既有测试 import 路径不变）
// - validator.rs：use super::allowlist::DependencyAllowlist → use crate::shared::policy::dependency::DependencyAllowlist;

// 删除文件：src/agent/tool/builtin/script/allowlist.rs
```

---

## 调用关系

```
policy::dependency::DENO_ALLOWLIST_TABLE ──▶ script/mod.rs description（步骤 6 拼接）
policy::dependency::DependencyAllowlist ──▶ script/validator.rs 静态校验
                                      └──▶ agent/external/skill/audit.rs（复用 ScriptValidator 透传）
```

---

## 设计要点

1. **npm:* 白名单单一来源 = `DENO_ALLOWLIST_TABLE`**：机器判定（HashSet）从其实例名前缀构造，提示词也从同一表拼接——表即真相，杜绝"判定放行了但提示词没说"或反之。
2. **非 npm 前缀不混入提示词表**：`./`、`jsr:@std/`、`node:` 是前缀判定项，放入 `STATIC_PREFIXES` 只参与构造 HashSet，避免在 description 里展示生硬前缀（其中 `jsr:@std/*`、`node:fs 等 Node 内置模块` 由提示词固定文案承载，见步骤 6）。
3. **重导出保兼容**：`script/mod.rs` 以 `pub use crate::shared::policy::dependency::DependencyAllowlist;` 重导出，既有 import（含单元测试）无需改动，仅改类型来源。
4. **表与现有 allowlist 集合核对 + 有意外扩**：迁移时在既有 7 库基础上**有意新增** `npm:sheetjs`、`npm:exceljs`（Excel 读写），运行时放行集合由 7 扩为 9（用户确认，ADR-043 实施补充存档）；既有回归用例（`script_runtime.rs` 中 pptxgenjs、`./`、`node:`、`jsr:@std/`）仍需通过。