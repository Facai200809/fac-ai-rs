# 步骤 4：PythonTool 与注册接线

> 文件：`src/agent/tool/builtin/python/mod.rs`、`src/agent/tool/builtin/mod.rs`、`src/agent/mod.rs`
> 依赖：[步骤 2](./02-validator.md)、[步骤 3](./03-runner.md)

---

## 目标

实现 `PythonTool`（Tool trait）并把 `run_python_script` 注册进 `ToolRegistry`，贯通 `AppConfig.python_path` → `register_builtin_tools` → `PythonTool`。

---

## 模块结构

```
src/agent/tool/builtin/python/
├── mod.rs            ← PythonTool：Tool trait 实现 + 模块出口（pub mod 登记 validator/runner）
├── validator.rs      ← 步骤 2
└── runner.rs         ← 步骤 3

src/agent/tool/builtin/mod.rs   ← pub mod python; register_builtin_tools 增 python_path 参数 + 注册
src/agent/mod.rs               ← build_registry 从 cfg.agent.python_path 取 python 路径传入
```

---

## 核心定义

`src/agent/tool/builtin/python/mod.rs`：

```rust
//! 内置工具集 —— Python 脚本运行时（run_python_script + venv 沙箱 + 静态校验）—— ADR-041

mod runner;
mod validator;
mod script_policy;

pub use runner::PythonRunner;
pub use validator::PythonValidator;

use std::path::PathBuf;
use crate::agent::tool::{Tool, ToolContext};
use crate::shared::schema::chat::ToolResult;

/// Python 脚本执行工具——agent 的通用 Python 数据处理能力
///
/// LLM 调用 `run_python_script` 时提供 `file_path`（workspace 内已存在的 `.py` 脚本）。
/// 先在 venv 预装白名单库的隔离环境中执行；安全由 PythonValidator（正则快检）+ venv 缺包拦截兜底。
/// 网络全开（对齐 Deno）；文件读写限 workspace（CWD 锁死）。
pub struct PythonTool {
    runner: PythonRunner,
    validator: PythonValidator,
}

impl PythonTool {
    pub fn new(python_path: PathBuf) -> Self {
        Self {
            runner: PythonRunner::new(python_path),
            validator: PythonValidator::new(),
        }
    }
}

#[async_trait::async_trait]
impl Tool for PythonTool {
    fn name(&self) -> &str { "run_python_script" }

    fn description(&self) -> &str {
        "在 Python 虚拟环境（预装 pandas/numpy/openpyxl/python-docx/pypdf/requests）中执行脚本处理数据。\
         本工具是 Python 环境（不是 Deno）。\n\
         前置：脚本须先经 write_file 落盘为 workspace 内的 .py 文件，本工具只接收 file_path（相对 workspace）。\n\
         可直接 import：pandas、numpy、openpyxl、python_docx、pypdf、requests 及标准库。\
         文件读写限 workspace 目录（相对路径 = workspace 内）。\
         网络访问默认可用（同 Deno）。\n\
         禁止：import os/subprocess/socket/pty 等危险模块；os.system、eval、exec、__import__ 等动态执行。\n\
         失败后请用 edit_file 定点修补脚本再重跑。"
    }

    fn schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "file_path": {
                    "type": "string",
                    "description": "workspace 内已存在的 .py 脚本文件相对路径"
                }
            },
            "required": ["file_path"]
        })
    }

    fn read_only(&self) -> bool { false }  // 有状态，串行调度

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let file_path = args["file_path"].as_str().unwrap_or("");
        if file_path.is_empty() {
            return ToolResult::error(&ctx.session_id,
                "缺少 file_path 参数，请提供 workspace 内已存在的 .py 脚本文件路径");
        }
        // 防线 A：file_path 校验（workspace 内 + .py 扩展），读取前执行
        let full = match self.validator.resolve_script_path(file_path, &ctx.workspace) {
            Ok(p) => p,
            Err(msg) => return ToolResult::error(&ctx.session_id, msg),
        };
        // 读取脚本
        let code = match tokio::fs::read_to_string(&full).await {
            Ok(c) => c,
            Err(e) => return ToolResult::error(&ctx.session_id,
                format!("读取脚本失败 {}：{e}", full.display())),
        };
        // 防线 B：静态安全校验
        if let Err(violations) = self.validator.validate(&code, &ctx.workspace) {
            return ToolResult::error(&ctx.session_id,
                format!("脚本安全校验未通过：\n{}", violations.join("\n")));
        }
        // 执行（venv python，CWD 锁 workspace）
        match self.runner.run(&full, ctx).await {
            Ok(output) => ToolResult::ok(&ctx.session_id, output),
            Err(e) => ToolResult::error(&ctx.session_id, format!("脚本执行失败：{e}")),
        }
    }
}
```

`src/agent/tool/builtin/mod.rs`——登记模块 + 注册函数：

```rust
/// Python 脚本运行时工具（run_python_script + venv 沙箱）
pub mod python;

pub fn register_builtin_tools(
    registry: &mut ToolRegistry,
    deno_path: &Path,
    python_path: &Path,          // ← 新增参数（透传 cfg.agent.python_path）
    db: Option<DatabaseConnection>,
    searxng_url: Option<String>,
) {
    // 脚本运行时（步骤 7）
    registry.register(Arc::new(script::ScriptTool::new(deno_path.to_path_buf())));
    // Python 脚本运行时（ADR-041）
    registry.register(Arc::new(python::PythonTool::new(python_path.to_path_buf())));
    // ... 其余不变
}
```

`src/agent/mod.rs`——`build_registry`（`agent/mod.rs:418` 附近）：

```rust
let deno_path = PathBuf::from(&cfg.agent.deno_path);
let python_path = PathBuf::from(&cfg.agent.python_path);
tool::builtin::register_builtin_tools(
    &mut registry,
    &deno_path,
    &python_path,      // ← 新增实参
    db,                // 依现有调用位置传 db
    searxng_url,       // 依现有调用位置传
);
```

---

## 调用关系

```
build_registry (agent/mod.rs)
   │  cfg.agent.python_path
   ▼
register_builtin_tools(registry, deno_path, python_path, db, searxng_url)
   ▼
registry.register(PythonTool::new(python_path))
   │
   ▼  LLM 调用 run_python_script(file_path)
PythonTool::call
   ├── resolve_script_path        → .py + workspace 边界
   ├── read_to_string
   ├── validator.validate         → 正则快检（危险 import/API/路径）
   └── runner.run                 → venv python + CWD + timeout
```

---

## 设计要点

1. **工具名称 `run_python_script`**：与 `run_script_by_deno` 区分；命名清晰表达"Python"运行时（ADR-041 决策 1）。
2. **description 明确 Python 生态与白名单库**：告诉 LLM 可直接 import 的预装库（pandas/numpy/openpyxl/python-docx/pypdf/requests），避免 LLM 误用 TS 写法或 import 未预装库。
3. **read_only = false**：脚本可能写文件、改状态，走串行调度（同 ScriptTool）。
4. **复用 Tool trait / ToolResult / ToolContext**：无新增共享类型；`ToolResult` 来自 `shared::schema::chat`（符合依赖方向）。
5. **注册参数透传是四处联动**：`loader.rs` 字段（步骤 1）、`mod.rs` 参数 + 注册、`agent/mod.rs` 调用实参——三处须同时更新（对齐 `searxng_url` 的联动模式，coding-rule 强调联动）。测试 `builtin_tools.rs` 的调用断言也需同步（步骤 5）。

---

## 设计决策记录

- 复用：`Tool` trait、`ToolResult`、`ToolContext`、`registry.register` 模式、`resolve_script_path` 模式、`register_builtin_tools` 的参数透传模式。
- 新建：`PythonTool` 本体；模块独立（不并入 `script`，因 PythonValidator/Runner 与 Deno 版逻辑差异大，独立模块边界清晰。