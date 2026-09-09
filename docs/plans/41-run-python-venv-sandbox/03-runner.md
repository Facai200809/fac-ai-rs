# 步骤 3：Python 运行器

> 文件：`src/agent/tool/builtin/python/runner.rs`
> 依赖：[步骤 1](./01-config.md)（依赖 `python_path` 配置；校验器解耦，本步骤聚焦运行）

---

## 目标

实现 `PythonRunner`：通过 `tokio::process::Command` 启动 venv 中的 python 执行 `.py` 脚本，CWD 锁死 workspace，网络全开，叠加 **`resource.setrlimit` 资源限制（内存/CPU/文件数）** 与超时、输出截断。**对齐 `DenoRunner` 的运行模式**，但无 Deno 的 CLI 权限 flags，安全边界由「venv 预装白名单 + 前置校验 + setrlimit」承担。

---

## 模块结构

```
src/agent/tool/builtin/python/
├── runner.rs       ← PythonRunner：spawn venv python 执行脚本
└── mod.rs          ← 出口（步骤 4 补登记）
```

---

## 核心定义

```rust
/// Python 脚本执行器
///
/// 启动配置的 venv 中的 python 子进程执行脚本。
/// 无 Deno 式 CLI 权限 flags；安全由「venv 预装白名单库 + PythonValidator 前置校验
/// + resource.setrlimit 资源限制」承担。rlimit 在 python 进程内通过 -c 注入设置。
pub struct PythonRunner {
    /// Python 可执行路径（指向 venv bin/python），构造时做路径探测
    python_path: PathBuf,
}

impl PythonRunner {
    /// 创建执行器
    ///
    /// `python_path` 指向 uv 管理的 venv 的 python 二进制（从 AppConfig 读取）。
    pub fn new(python_path: PathBuf) -> Self { { ... } }

    /// 执行脚本文件
    ///
    /// `script_path` 须已存在且经 resolve_script_path 校验（workspace 内 .py）。
    /// 用 tokio::time::timeout 包裹，失败时给出友好错误（含 python 未安装提示）。
    pub async fn run(&self, script_path: &Path, ctx: &ToolContext) -> anyhow::Result<String> {
        { ... }
    }

    /// 构造并执行 python 命令（CWD 设为 workspace，stderr/stdout piped，超时包裹）
    async fn exec_python(&self, script_path: &Path, workspace: &Path) -> anyhow::Result<std::process::Output> {
        { ... }
    }
}

/// 解析 Python 可执行路径：
/// 1. 绝对路径存在 → 直接用
/// 2. 裸名（如 "python"）→ 探测常见 venv/系统位置
/// 3. 找不到 → 返回原值，让 OS PATH 解析（失败时给出友好错误）
fn resolve_python_path(configured: &PathBuf) -> PathBuf { { ... } }

/// 截断输出到 10KB
fn truncate_output(s: &str) -> String { { ... } }
```

---

## 调用关系

```
PythonTool::call
   ▼
PythonRunner::run(script_path, ctx)
   ├── timeout(Duration::from_secs(120), exec_python(script_path, workspace))
   │     └── Command::new(python_path)
   │           .arg("-c").arg(RLIMIT_BOOTSTRAP)     ← 先注入 setrlimit 再 exec 目标脚本
   │           .arg(script_path)
   │           .current_dir(workspace)              ← 相对路径 = workspace 内
   │           .stdin(null).stdout(piped).stderr(piped).output()
   │     RLIMIT_BOOTSTRAP：python -c 一次性引导码，进程内 setrlimit
   │       RLIMIT_AS（内存）/ RLIMIT_CPU（CPU 秒数）/ RLIMIT_NOFILE（文件描述符数）
   │       随后 os.execv(sys.executable, [python, script_path]) 移交控制权给脚本
   ├── 成功 → truncate_output(stdout) → Ok
   ├── 非零 → stderr + stdout 拼接 → bail（含退出码）
   ├── 启动失败 → 若 "No such file or directory" → 友好提示装 python
   └── 超时 → bail("脚本执行超时")
```

---

## 设计要点

1. **无运行时权限 flags，安全靠前端 + 资源限制**：Python 无 Deno 式 `--allow-read/write/net`。安全由三层承担：venv 预装白名单（缺包拦截）+ `PythonValidator` 前置校验 + **`resource.setrlimit` 进程内资源限制**，再加 `tool_timeout_secs` 超时。这与 ADR-041 决策 2/4/5 一致——不做 VM 级隔离，但保留资源兜底。
2. **网络全开（ADR-041 决策 6）**：python 子进程默认继承环境，联网能力天然存在，对齐 Deno `--allow-net` 现状，不额外禁用。禁止进程创建靠静态校验禁 `subprocess`，不靠运行时。
3. **CWD = workspace**：相对路径天然落在 workspace 内，与静态校验器假设一致（同 DenoRunner）。
4. **超时**：`tokio::time::timeout` 包裹（当前 hardcode 120s，标注 TODO 从 `SessionConfig::tool_timeout_secs` 取，对齐 DenoRunner 现状）；超时杀进程。
5. **路径探测 `resolve_python_path`**：对齐 `resolve_deno_path`——裸名探测常见位置（如 `/opt/homebrew/bin/python3`、`/usr/local/bin/python3`）。配置了 venv 绝对路径则直接用。
6. **setrlimit 资源限制（ADR-041 决策 5）**：Python 无 CLI flag 层，故资源限制在**进程内**通过一次性引导码注入。`Command::new(python).arg("-c").arg(RLIMIT_BOOTSTRAP).arg(script_path)`——引导码先 `resource.setrlimit`。设三道：
   - `RLIMIT_AS`：虚拟内存上限（防内存炸弹，如 512MB～1GB，对齐 Deno `--max-old-space-size` 量级）
   - `RLIMIT_CPU`：CPU 秒数上限（防死循环，如 120s，对齐 timeout）
   - `RLIMIT_NOFILE`：文件描述符上限（防文件句柄耗尽，如 256）
   设置成功后 `os.execv(sys.executable, [python, script_path])` 将控制权交给目标脚本，rlimit 在 exec 后仍然生效（exec 不重置已设 rlimit）。此路径天然满足「脚本内无 uv/pip 可调」（引导码只 import `resource/os/sys`，不引入 pip）。
7. **不给 pip 能力**：真正"无 pip install 权限"由"venv 预装白名单 + 静态禁 import subprocess/os.system + 禁 `pip` 字符串调用"共同保证；runner 本身不额外限制（无法在子进程内禁 pip，除非 venv python 无 pip 模块——uv 建的 venv 通常带 pip，故依赖静态校验拦截 `import pip`、`subprocess`、`os.system`）。若需更强，可在 validator 的 forbidden_imports 加 `pip`（见步骤 2 策略）。
8. **输出截断**：复用 `builtin/mod.rs` 的 `truncate_text`（或本地 `truncate_output` 同构逻辑，10KB）。

---

## 设计决策记录

- 复用：`DenoRunner::run` 的结构（timeout + CWD + stderr/stdout + 截断 + 友好错误）、`resolve_*_path` 探测模式、`truncate_text`（builtin/mod.rs）。
- 新建：`PythonRunner` 本体；安全模型从"Deno CLI flags"改为"venv 白名单 + 静态校验前置 + setrlimit 进程内资源限制"（无运行时 flag 层）。