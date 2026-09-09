# 实现计划：Run Python 虚拟环境沙箱工具（ADR-041）

> 目标：新增 `run_python_script` 内置工具，沿用现有 `run_script_by_deno` 的权限模型（依赖白名单 + 静态校验 + 运行时限制），在 uv 管理的全局共享 Python venv 中执行落盘的 `.py` 脚本，实现稳定的 Python 脚本执行能力。
> 验证：`cargo check` 编译通过；`cargo test` 全绿；`cargo clippy` 无新增告警；手动以 `python-path` 指向真实 venv 跑通一个 `.py` 脚本并返回 stdout。

---

## 架构总览

最终文件结构：

```
src/
├── shared/config/                      ← 配置（[agent] segment）
│   └── loader.rs                       ← 新增 python-path 配置字段（类似 deno-path）
├── agent/tool/builtin/
│   ├── mod.rs                          ← 登记 python 模块 + register_builtin_tools 透传 python-path
│   └── python/                         ← 新模块（run_python_script）
│       ├── mod.rs                      ← PythonTool：Tool trait 实现 + 模块出口
│       ├── validator.rs                ← PythonValidator：Python 安全静态校验
│       ├── runner.rs                   ← PythonRunner：spawn venv python 执行
│       └── script_policy.rs            ← 禁止 import 黑名单 + 禁止 API/节点模式 + 路径边界（策略集中）
├── agent/mod.rs                        ← build_registry 从 AppConfig 取 python-path 传入
└── test/unit/
    ├── builtin_tools.rs                ← 注册数量/名称断言追加
    └── python_tool.rs                  ← 新单元测试：校验器 + runner（mock/discovery）
```

职责一览：

| 文件 | 职责 |
|------|------|
| `shared/config/loader.rs` | `python-path` 配置字段，默认 `python`；校验非空 |
| `python/mod.rs` | `PythonTool`（name/description/schema/call），复用 Tool trait |
| `python/validator.rs` | `PythonValidator::validate(code)`：正则快检黑名单 + 禁止 API 模式 + 路径边界 |
| `python/runner.rs` | `PythonRunner::run(script_path, ctx)`：spawn venv python + setrlimit 资源限制 + timeout + 输出处理 |
| `python/script_policy.rs` | 禁止 import 名集合、禁止 API 模式、禁止内建含危险模块集合（策略集中，便于维护） |
| `builtin/mod.rs` | `register_builtin_tools` 增 `python_path` 参数，注册 `PythonTool` |
| `test/unit/python_tool.rs` | 校验器用例 + runner 用例 |

---

## 步骤索引表

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| [01](./01-config.md) | `shared/config/loader.rs`、`config.example.toml` | 配置层：`python-path` 字段 + 默认值 + 校验 | 无 |
| [02](./02-validator.md) | `python/validator.rs`、`python/script_policy.rs` | Python 静态安全校验（正则快检黑名单 + 禁止 API 模式 + 路径边界） | 01 |
| [03](./03-runner.md) | `python/runner.rs` | Python 运行器：spawn venv python + 网络全开 + setrlimit + timeout + 输出截断 | 01 |
| [04](./04-tool-and-register.md) | `python/mod.rs`、`builtin/mod.rs`、`agent/mod.rs` | `PythonTool` + 注册接线 + AppConfig 透传 | 02, 03 |
| [05](./05-tests.md) | `test/unit/builtin_tools.rs`、`test/unit/python_tool.rs` | 单元测试 + 注册数量断言更新 | 04 |

---

## 依赖关系图

```
01-config（配置字段）
   │
   ├──▶ 02-validator（PythonValidator，无运行时依赖 venv）
   │
   └──▶ 03-runner（PythonRunner，依赖 python-path）
             │
             ▼
       04-tool-and-register（PythonTool 聚合 validator+runner + 注册）
             │
             ▼
       05-tests（单元 + 注册断言）
```

- 02 与 03 无强依赖，可**并行**开发（在 01 落地后）。

---

## 约定

- **依赖方向**：新增代码全部落在 `agent/tool/builtin/python/`（应用层）+ `shared/config`（共享层），遵循 `agent → shared`，不引入跨层反向依赖。
- **import 规范**：跨模块绝对路径 `use crate::shared::...`；模块内部 `use crate::agent::tool::builtin::python::...`。
- **命名**：Python 侧标识符（黑名单模块名等）为英文常量名；Rust 侧类型/函数沿用项目既有命名风格；注释中文。
- **注释语言**：中文。
- **复用优先**：`Tool`/`ToolContext`/`ToolResult`/`resolve_workspace_path`/截断逻辑均复用既有实现，**不重复造轮子**；仅"Python 专属"的校验逻辑与运行器新建（Deno 的 validator/runner 是 TS 专属，不可直接复用，见各步骤「复用决策」）。
- **不替身**：本计划只定义接口与调用链，不写函数体实现（用 `{ ... }` 占位）。

---

## 关键设计决策摘要（详见各步骤）

1. **沙箱 = venv + 三层防线，不用 Docker/Vm**（ADR-041）：静态校验（正则快检）+ 预装白名单 venv 缺包天然拦截 + 运行时限制（setrlimit + timeout）。网络全开。
2. **PythonValidator 用正则快检（用户决策）**：与 `run_script_by_deno` 的 `ScriptValidator` 完全对称、零新依赖；import 策略用「禁止黑名单」，普通第三方库交由 venv 缺包兜底，避免维护两套名单脱节。
3. **静态校验不依赖 venv 运行时**：validator 是纯 Rust 正则快检，与 runner 解耦——校验先行、实施受限；runner 只用 venv python 执行。
4. **runner 不加 deny-pip**：不给脚本 `pip install` 权限靠「venv 只装白名单库 + 静态禁 import 子进程/未授权内建 + 禁 `pip` 禁止调用」三层合力（见 02/03），而不是运行时 seccomp/容器。
5. **网络全开**：对齐 Deno `--allow-net` 现状，python 子进程默认不禁网（ADR-041 决策 6）。

---

## 验收

- `cargo check` 无错误；`cargo test` 全绿；`cargo clippy` 无新增告警。
- 新工具 `run_python_script` 出现在注册表，`build_registry` 从 `AppConfig` 传入 `python_path`。
- 校验器拒绝：`import os`、`import subprocess`、`import socket`、`os.system`、`eval`、`exec`、`__import__`、越权 `open('../x')`。
- 校验器放行：`import pandas`、`import numpy`、普通文件读写（workspace 内）。
- 手动验证：配置 `python-path` 指到预装 pandas 的 venv，写 `.py` 调 `pandas` 聚合 CSV，经 `run_python_script` 返回 stdout 摘要。