# 步骤 2：脚本类型扩展名白名单（Deno + Python）下沉

> 文件：`src/shared/policy/script.rs`、`src/agent/tool/builtin/script/validator.rs`、`src/agent/tool/builtin/python/validator.rs`
> 依赖：[步骤 1](./01-policy-module-artifact.md)

---

## 目标

把 Deno（`.ts/.tsx/.js`）与 Python（`.py`）脚本类型扩展名白名单收拢到 `policy::script`，两处 validator 不再各自声明本地常量。

---

## 模块结构

```
src/shared/policy/
├── mod.rs        ← +pub mod script;
└── script.rs     ← +DENO_ALLOWED_SCRIPT_EXTENSIONS + PY_ALLOWED_SCRIPT_EXTENSIONS
```

---

## 核心定义

```rust
// shared/policy/script.rs
//! 脚本类型扩展名白名单（run_script / run_python_script 执行文件类型）
/// Deno（run_script_by_deno）允许执行的脚本扩展名
pub const DENO_ALLOWED_SCRIPT_EXTENSIONS: &[&str] = &["ts", "tsx", "js"];
/// Python（run_python_script）允许执行的脚本扩展名
pub const PY_ALLOWED_SCRIPT_EXTENSIONS: &[&str] = &["py"];

// agent/tool/builtin/script/validator.rs（变更）
// - 删除本地：const ALLOWED_SCRIPT_EXTENSIONS: [&str; 3] = ["ts","tsx","js"];
// - 改用：use crate::shared::policy::script::DENO_ALLOWED_SCRIPT_EXTENSIONS;
// - resolve_script_path 内引用改为 policy 常量

// agent/tool/builtin/python/validator.rs（变更）
// - 删除本地：const ALLOWED_SCRIPT_EXTENSIONS: [&str; 1] = ["py"];
// - 改用：use crate::shared::policy::script::PY_ALLOWED_SCRIPT_EXTENSIONS;
```

---

## 调用关系

```
policy::script::DENO_ALLOWED_SCRIPT_EXTENSIONS ──▶ script/validator::resolve_script_path
policy::script::PY_ALLOWED_SCRIPT_EXTENSIONS  ──▶ python/validator::resolve_script_path
```

---

## 设计要点

1. **两类脚本类型白名单同放 `policy::script`**：Deno 与 Python 的"可执行文件类型"语义相近，集中一处便于整体审阅脚本边界；但保持两个独立常量，互不混用。
2. **仅下沉常量、不动校验逻辑**：`resolve_script_path` 的判定结构原样保留，只替换常量来源——保证行为零变化，避免连带返工。
3. **校验回归**：`test/unit/script_runtime.rs`、`test/unit/python_tool.rs` 中扩展名相关用例必须通过（拒绝 `.exe`、越权路径等）。