# 步骤 6：工具 description 提示词从 policy 清单拼接

> 文件：`src/agent/tool/builtin/script/mod.rs`、`src/agent/tool/builtin/python/mod.rs`、`src/agent/external/skill/skill_script.rs`
> 依赖：[步骤 3](./03-deno-dependency-whitelist.md)、[步骤 4](./04-python-policy.md)、[步骤 5](./05-skill-import-dedup.md)

---

## 目标

把硬编码在工具 `description`（提示词）里的 Deno 可用库、Python 预装库、Python 禁模块清单、skill_script 可执行脚本类型，改为从 `shared/policy` 的清单表拼接生成，保证提示词与运行时判定同源。

> 用户评审裁定：**提示词拼接允许补齐更全**——可为 npm 库补 gloss、并列全禁模块列表（builtins/imp 等原文未列项），无需保守保持原文字面量。

---

## 核心定义

```rust
// agent/tool/builtin/script/mod.rs（description 由 &'static str 改为惰性拼接字符串）
use std::sync::OnceLock;
use crate::shared::policy::dependency::DENO_ALLOWLIST_TABLE;
use crate::shared::policy::join_text;

fn script_tool_description() -> &'static str {
    static DESC: OnceLock<String> = OnceLock::new();
    DESC.get_or_init(|| {
        let libs = DENO_ALLOWLIST_TABLE
            .iter()
            .map(|(name, gloss)| {
                if gloss.is_empty() { name.to_string() }
                else { format!("{name}（{gloss}）") }
            })
            .collect::<Vec<_>>()
            .join("、");
        format!(
            "在 Deno 沙箱中执行 TypeScript/JavaScript 脚本处理数据。... \
             可直接使用：jsr:@std/*（标准库）、{libs}、node:fs 等 Node 内置模块。... \
             禁止：动态 import()、创建子进程（Deno.Command）、监听端口（Deno.listen）、读取环境变量（Deno.env）。"
        )
    })
}

// Tool trait 的 description(&self)-> &str 内应此实现（保持返回 &str 签名，不改 trait）

// agent/tool/builtin/python/mod.rs（同理）
use crate::shared::policy::python::PY_PREINSTALL_TABLE;
use crate::shared::policy::python::PythonScriptPolicy;

fn python_tool_description() -> &'static str {
    static DESC: OnceLock<String> = OnceLock::new();
    DESC.get_or_init(|| {
        let pkgs = PY_PREINSTALL_TABLE
            .iter()
            .map(|(name, gloss)| {
                let shown = if gloss.is_empty() { name.to_string() }
                            else { format!("{name}（{gloss}）") };
                shown
            })
            .collect::<Vec<_>>()
            .join("、");
        let forbidden = PythonScriptPolicy::new().forbidden_imports.join("、");
        format!(
            "在 Python 虚拟环境（预装 {pkgs}）中执行脚本处理数据。... \
             可直接 import：{pkgs} 及 Python 标准库。... \
             禁止：import {forbidden} 等危险模块；os.system、eval、exec、__import__ 等动态执行能力。"
        )
    })
}

// agent/external/skill/skill_script.rs（description 的脚本类型段改为拼接）
use crate::shared::policy::skill_script::EXTENSION_ROUTE;
use crate::shared::policy::join_list;

fn skill_script_tool_description() -> &'static str {
    static DESC: OnceLock<String> = OnceLock::new();
    DESC.get_or_init(|| {
        let progs = join_list(
            &EXTENSION_ROUTE
                .iter()
                .map(|(e, _p)| e)
                .collect::<Vec<_>>(),
        );
        format!(
            "...在技能目录执行指定语言的脚本（{progs}）。扩展名决定执行引擎：\
             .py→uv（支持 `--with` 参数注入依赖）、.sh→bash、.swift→swift。..."
        )
    })
}
```

> 说明：`deno_path`/`python_path`/`with` 等非清单文案（示例代码、`edit_file` 提示、文件前缀说明）保持原有字面量，仅替换**清单相关**子串。

---

## 调用关系

```
policy::dependency::DENO_ALLOWLIST_TABLE  ──▶ script/mod.rs::description（OnceLock 缓存）
policy::python::PY_PREINSTALL_TABLE       ──▶ python/mod.rs::description
policy::python::PythonScriptPolicy        ──▶ python/mod.rs::description（禁模块列举）
policy::skill_script::EXTENSION_ROUTE     ──▶ skill_script.rs::description（脚本类型拼接）
```

---

## 设计要点

1. **`description` 仍是 `&str`（不改 Tool trait）**：用 `OnceLock<String>` 惰性初始化一次，`description(&self) -> &str` 返回 `DESC.get().unwrap()`，保持 trait 签名与既有调用兼容。
2. **只拼接清单、不搬其余文案**：示例、`edit_file`、`.py→uv` 的 `with` 说明等非策略文案留待字面量（skill_script 中 `.py/.sh/.swift→引擎` 映射由 `EXTENSION_ROUTE` 驱动，值随清单变化符合意图）。
3. **同源保障**：提示词所用表格与运行时判断所用列表（`DependencyAllowlist` 由 `DENO_ALLOWLIST_TABLE` 构造、`PythonScriptPolicy` 黑名单、`EXTENSION_ROUTE` 命令路由）同源，增删清单即同步影响判断与提示词。
4. **允许补齐更全（用户裁定）**：为 npm 库补 gloss、Python 禁模块列出全部条目（含 builtins/imp），提示词比原文更全，属预期，不要求保守回退。
5. **静态禁项（Deno 运行时限制）保留字面量**：Deno 的"动态 import/Deno.Command 等"属运行时 flag 背书、非 Rust 清单，本步不改其表述（如后续需要再立枚举）。
6. **`join_list` 复用**：步骤 1 定义的 `join_list` 在此用于 skill_script 的脚本类型拼接，避免死代码。