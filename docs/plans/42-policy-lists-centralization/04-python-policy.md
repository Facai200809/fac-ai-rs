# 步骤 4：Python 策略（禁模块/API 黑名单 + 预装库白名单）下沉

> 文件：`src/shared/policy/python.rs`、`src/agent/tool/builtin/python/script_policy.rs`、`src/agent/tool/builtin/python/mod.rs`、`src/agent/tool/builtin/python/validator.rs`
> 依赖：[步骤 1](./01-policy-module-artifact.md)、[步骤 2](./02-script-type-whitelists.md)

---

## 目标

把 `PythonScriptPolicy`（禁止 import 模块 + 禁止 API 模式黑名单）下沉到 `policy::python`；同时建立 Python 预装库白名单（含提示词表），供 description 提示词拼接、并与运行时判定同源。

---

## 模块结构

```
src/shared/policy/
├── mod.rs        ← +pub mod python;
└── python.rs     ← +PythonScriptPolicy + PY_PREINSTALL_TABLE
```

---

## 核心定义

```rust
// shared/policy/python.rs
//! Python 脚本策略：禁止项黑名单 + 预装白名单库（script_policy.rs 迁入 + 预装库表）
/// 预装白名单库表（包名, 提示词标注）——唯一事实源，供 description 拼接，与 venv 预装语义一致
pub const PY_PREINSTALL_TABLE: &[(&str, &str)] = &[
    ("pandas",      ""),
    ("numpy",       ""),
    ("openpyxl",    ""),
    ("python-docx", "docx"),
    ("pypdf",       ""),
    ("requests",    ""),
];

/// Python 脚本校验策略（禁止项集中定义）
pub struct PythonScriptPolicy {
    /// 禁止 imported 的危险模块名（精确/前缀命中即拒）
    pub forbidden_imports: Vec<&'static str>,
    /// 禁止的 API 调用模式（正则 + 原因说明）
    pub forbidden_patterns: Vec<(&'static str, &'static str)>,
}
impl PythonScriptPolicy {
    /// 默认策略：forbidden_imports = [subprocess, os, socket, pty, ctypes, importlib, builtins, imp]
    ///              forbidden_patterns = [eval/exec/execfile/__import__/compile/globals/locals/os.system/os.popen/os.environ/pip...]（原样搬移）
    pub fn new() -> Self { { ... } }
}
impl Default for PythonScriptPolicy { fn default() -> Self { Self::new() } }

// agent/tool/builtin/python/mod.rs（变更）
// - 删除：mod script_policy; + pub use script_policy::PythonScriptPolicy;
// - 改为：pub use crate::shared::policy::python::PythonScriptPolicy;
// - validator.rs：use super::script_policy::PythonScriptPolicy → use crate::shared::policy::python::PythonScriptPolicy;
// - 若删除 script_policy.rs：validator/mod.rs 不再有本地 script_policy 模块（见设计要点 3）

// agent/tool/builtin/python/validator.rs（变更）
// - 脚本扩展名校验改用 crate::shared::policy::script::PY_ALLOWED_SCRIPT_EXTENSIONS（步骤 2 已改）
// - PythonScriptPolicy 改用 policy::python
```

---

## 调用关系

```
policy::python::PY_PREINSTALL_TABLE  ──▶ python/mod.rs description（步骤 6 拼接）
policy::python::PythonScriptPolicy   ──▶ python/validator.rs（forbidden_imports/patterns 扫描）
                                     └──▶ python/mod.rs（description 禁模块列举，步骤 6）
policy::script::PY_ALLOWED_SCRIPT_EXTENSIONS ──▶ python/validator.rs（步骤 2）
```

---

## 设计要点

1. **黑名单主定义迁 policy，agent 重导出兼容**：`python/mod.rs` 以 `pub use crate::shared::policy::python::PythonScriptPolicy;` 重导出，`test/unit/python_tool.rs` 既有 import 不变。
2. **预装库白名单需要提示词标注**：`python-docx`（连字符包名）在提示词中以 `docx`（import 名）出现，故用 `(包名, 标注)` 表表达；`deploy.sh` 的 `PY_WHITELIST_PKGS`（bash）与表同值但跨语言无法共享——在本文件显著注释标注"与 scripts/deploy.sh PY_WHITELIST_PKGS 保持一致，改动需双端同步"。
3. **`script_policy.rs` 的去留**：建议删除本地文件、统一走 policy（避免双份）。若保留为薄 `pub use` 转发仅在确有外部路径引用时采用；**默认删除**。
4. **blacklist 值完全不动**：forbidden_imports / forbidden_patterns 逐项原样搬移，禁止顺带增删，避免改变校验行为；回归依赖 `python_tool.rs` 全用例。