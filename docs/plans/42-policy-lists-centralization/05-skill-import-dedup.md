# 步骤 5：技能上传扩展名去重合并 + 跳过黑名单 + 命令路由下沉

> 文件：`src/shared/policy/skill_import.rs`、`src/shared/policy/skill_script.rs`、`src/gateway/handler/business/skill.rs`、`src/worker/skill_import.rs`、`src/agent/external/skill/skill_script.rs`
> 依赖：[步骤 1](./01-policy-module-artifact.md)

---

## 目标

把两份内容一致的技能上传扩展名白名单合并去重为 policy 中一份；把压缩包静默跳过黑名单与 `run_skill_script` 命令路由白名单一并下沉。

---

## 模块结构

```
src/shared/policy/
├── mod.rs             ← +pub mod skill_import; +pub mod skill_script;
├── skill_import.rs    ← +SKILL_IMPORT_EXTENSIONS + SKIP_* 黑名单常量
└── skill_script.rs    ← +ALLOWED_PROGRAMS + 扩展名→命令路由表
```

---

## 核心定义

```rust
// shared/policy/skill_import.rs
//! 技能压缩包导入策略：上传扩展名白名单 + 元数据跳过黑名单
/// 技能上传文件扩展名白名单（原 gateway/skill.rs 与 worker/skill_import.rs 两份一致清单合并）
pub const SKILL_IMPORT_EXTENSIONS: &[&str] = &[
    "md", "json", "xls", "xlsx", "ppt", "pptx", "doc", "docx", "ts", "html",
    "py", "sh", "swift", "tsx", "xsd",
];
/// 压缩包内静默跳过条目的路径前缀黑名单（如 __MACOSX/ 整目录）
pub const SKIP_PATH_PREFIXES: &[&str] = &["__MACOSX/"];
/// 文件名以该前缀开头的条目视为 AppleDouble 资源分支，静默跳过
pub const SKIP_FILENAME_LEADING_DOTS: &[&str] = &["._"];

// shared/policy/skill_script.rs
//! run_skill_script 命令路由白名单（原 skill_script.rs 迁入）
/// 本机允许执的命令白名单
pub const ALLOWED_PROGRAMS: &[&str] = &["uv", "python3", "bash", "swift"];
/// 扩展名 → 命令 路由表（单一来源，供 command_for 匹配与描述）
pub const EXTENSION_ROUTE: &[(&str, &str)] = &[
    ("py",    "uv"),      // uv run [--with ...] script
    ("sh",    "bash"),    // bash script
    ("swift", "swift"),   // swift script
];

// gateway/handler/business/skill.rs（变更）
// - 删除本地：const ALLOWED_EXTENSIONS（行 48-51）与 fn is_allowed_extension（改引 policy）
// - 改用：use crate::shared::policy::skill_import::SKILL_IMPORT_EXTENSIONS;

// worker/skill_import.rs（变更）
// - 删除本地：const ALLOWED_EXTENSIONS（行 34-37）
// - should_skip 改用 policy 常量：paths.starts_with(SKIP_PATH_PREFIXES) / filename 前缀比对 SKIP_FILENAME_LEADING_DOTS
// - is_allowed_extension 用 policy::skill_import::SKILL_IMPORT_EXTENSIONS

// agent/external/skill/skill_script.rs（变更）
// - command_for 改用 policy::skill_script::{ALLOWED_PROGRAMS, EXTENSION_ROUTE} 构建匹配
// - 删除本地 const ALLOWED_PROGRAMS
```

---

## 调用关系

```
policy::skill_import::SKILL_IMPORT_EXTENSIONS ──▶ gateway/.../skill.rs（zip 预览/上传校验）
                                            └──▶ worker/skill_import.rs（zip 解压校验）
policy::skill_import::SKIP_*  ──▶ worker/skill_import.rs::should_skip
policy::skill_script::EXTENSION_ROUTE/ALLOWED_PROGRAMS ──▶ agent/external/skill/skill_script.rs::command_for
```

---

## 设计要点

1. **唯一一份扩展名清单**：gateway（预览/上传）与 worker（解压落盘）同一校验集合，合并为 policy::skill_import 一份，任何一侧增删都全局生效，杜绝"改 gateway 漏 worker"式漂移。
2. **跳过黑名单用常量化**：`__MACOSX/`、`._` 由散落字符串提升为具名常量，语义清晰、可审阅；`should_skip` 判定逻辑保留在 worker/还是随之入 policy 均可（约定：判定函数留在调用侧，策略常量入 policy）。
3. **命令路由表化**：原 `command_for` 的 match 分支（py/sh/swift）抽象为 `EXTENSION_ROUTE` 表，`command_for` 改为查表 + 保留 `.py` 的 with 参数 & 校验逻辑；`ALLOWED_PROGRAMS` 保留用于 debug_assert 与集中审阅。
4. **行为不变**：路由结果、跳过判定、错误文案（`仅允许 py/sh/swift`、`未知命令`）与迁入前一致，回归覆盖 `test/unit/skill_script.rs`、`test/unit/skill_import.rs`。