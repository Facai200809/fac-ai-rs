# 步骤 1：配置层新增 python-path

> 文件：`src/shared/config/loader.rs`、`src/shared/config/config.example.toml`
> 依赖：无

---

## 目标

为 `run_python_script` 配置 Python 可执行路径（指向 uv 管理的 venv `bin/python`），对齐 `deno-path` 的既有模式。

---

## 模块结构

```
src/shared/config/
├── loader.rs              ← [agent] 段新增 python-path 字段 + 默认 "python" + validate 校验
└── config.example.toml    ← 新增示例注释行
```

---

## 核心定义

`src/shared/config/loader.rs` 中，`AgentConfig`（`deno_path` 字段同段）新增：

```rust
/// Python 可执行路径（指向 uv 管理的 venv 的 python 二进制）
#[serde(rename = "python-path", default = "default_python_path")]
pub python_path: String,
```

默认值函数（对齐 `default_deno_path` 命名风格）：

```rust
/// python-path 默认值：裸名 "python"，交由 OS PATH 解析
fn default_python_path() -> String {
    "python".to_string()
}
```

`config.example.toml` 在 `deno-path` 旁新增：

```toml
workspace = "./workspace"
deno-path = "deno"
# Python 可执行路径（建议指向 uv 预装白名单库的 venv，如 /data/envs/facai-py/bin/python）
python-path = "python"
```

---

## 调用关系

```
AppConfig::from_file(...) → validate()  ← 新增校验：python_path 非空（复用 collect_field_errors 机制，EXEMPT_FIELDS 不含 python-path）
        │
        ▼
agent/mod.rs build_registry → cfg.agent.python_path  → register_builtin_tools
```

---

## 设计要点

1. **`python-path` 放 `[agent]` 段**：与 `deno-path`、`workspace` 同级，语义归属清晰（ADR-041 决策 3）；是 agent 运行时能力而非全局配置。 `collect_field_errors` 检查（`loader.rs:377`）已覆盖空字符串校验，`python-path` 不在 `EXEMPT_FIELDS` 即被要求非空——默认值兜底非空，无特殊情况。
2. **默认裸名 `"python"`**：对齐 `deno-path`（默认 `"deno"`）——若未配置，交由 OS PATH 解析；配置了 venv 则显式指向 `{venv}/bin/python`。关键：脚本运行时是否可调 `pip` 由**静态校验禁 import 子进程 + 预装白名单 venv** 共同保证（本工具默认指向的 python 不带 pip 能力即可），配置本身只提供路径，不承担安全职责（安全职责见步骤 02/03）。
3. **不校验路径存在**：对齐 `deno-path`（`resolve_deno_path` 在 runner 层探测）；配置层只保证非空。路径是否有效由 runner 启动时探测并给出友好错误（步骤 03）。

---

## 设计决策记录

- 复用：`AgentConfig` 序列化机制、`collect_field_errors` 校验、默认值函数命名风格。
- 新建：唯一新字段 `python_path` 及默认值函数。