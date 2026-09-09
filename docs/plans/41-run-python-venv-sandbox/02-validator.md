# 步骤 2：Python 静态安全校验

> 文件：`src/agent/tool/builtin/python/validator.rs`、`src/agent/tool/builtin/python/script_policy.rs`
> 依赖：[步骤 1](./01-config.md)（无强依赖，主要在 01 落地后开始；策略与校验器本身不读配置）

---

## 目标

实现 `PythonValidator`：在脚本执行前做正则快检，拦截已知危险 Python API / 未授权依赖 / 越权路径，作为三道防线的前沿。**与 `run_script_by_deno` 的 `ScriptValidator` 完全对称（正则快检，非 AST）**。

---

## 模块结构

```
src/agent/tool/builtin/python/
├── mod.rs              ← PythonTool 出口（步骤 4 补登记）
├── validator.rs        ← PythonValidator：校验逻辑
└── script_policy.rs    ← 策略集中：禁止 import / 禁止 API 模式 / 禁止内建（可维护）
```

---

## 核心定义

`script_policy.rs`——策略集中，便于后续扩展白名单：

```rust
/// Python 静态校验策略——禁止项集中定义，便于维护与审计
pub struct PythonScriptPolicy {
    /// 禁止 imported 的第三方/内建模块名（精确名 + 前缀规则）
    /// 命中即拒绝
    pub forbidden_imports: Vec<&'static str>,
    /// 禁止的 API 调用模式（正则 + 原因）
    pub forbidden_patterns: Vec<(&'static str, &'static str)>,
}

impl PythonScriptPolicy {
    /// 默认策略：禁止 os/subprocess/socket/importlib/pty 等危险模块，
    /// 禁止 os.system/os.popen/eval/exec/__import__/globals/locals/setattr 等动态执行
    pub fn new() -> Self { { ... } }
}
```

`validator.rs`——校验器：

```rust
/// Python 脚本静态校验器（正则快检，与 Deno ScriptValidator 对称）
pub struct PythonValidator {
    /// 校验策略
    policy: PythonScriptPolicy,
}

impl PythonValidator {
    pub fn new() -> Self { Self { policy: PythonScriptPolicy::new() } }

    /// 校验 Python 脚本源码
    ///
    /// 返回 Err(violations)（每项为人可读描述）或 Ok(())
    pub fn validate(&self, code: &str, workspace: &std::path::Path) -> Result<(), Vec<String>> {
        { ... }
    }

    /// 校验并解析 run_python_script 的 file_path，返回 workspace 内绝对路径
    /// 限 .py 扩展名 + workspace 边界（复用 resolve_workspace_path）
    pub fn resolve_script_path(&self, file_path: &str, workspace: &std::path::Path) -> Result<std::path::PathBuf, String> {
        { ... }
    }

    /// 提取代码中的 import 语句路径
    fn extract_imports(&self, code: &str) -> Vec<String> { { ... } }

    /// 提取代码中 `./` 或 `/` 开头的路径字面量
    fn extract_path_literals(&self, code: &str) -> Vec<String> { { ... } }

    /// 判断路径是否在 workspace 内（复用 Deno 版逻辑）
    fn is_within_workspace(&self, path: &str, workspace: &std::path::Path) -> bool { { ... } }
}
```

`validate()` 逻辑（三段，对应 Deno 版）：

```rust
// 1. 禁止 API 模式扫描（forbidden_patterns）
//    - 捕获 os.system( / os.popen( / eval( / exec( / execfile(
//    - 捕获 __import__( / importlib( / globals( / locals( / setattr( / open 越权（并入第3步）
// 2. import 白名单检查（extract_imports）
//    - 提取 import xxx / from xxx import ... 的根模块名
//    - 命中 forbidden_imports（os/subprocess/socket/importlib/pty 等）→ 拒绝（PRECISE 精确匹配）
//    - 其余第三方库：由 venv 预装白名单天然拦截（不在白名单即 ModuleNotFound），
//      validator 不重复维护"允许库列表"，避免与 venv 脱节
// 3. 路径字面量置于 workspace 内（复用 is_within_workspace，拒绝绝对路径 / 上级穿越）
```

---

## 调用关系

```
PythonTool::call
   │
   ├── resolve_script_path(file_path, workspace)   → 读取前校验扩展名 + 路径边界
   ├── tokio::fs::read_to_string(...)
   └── validate(code, workspace)                    → 内容静态校验
         ├── extract_imports → forbidden_imports 检查
         ├── forbidden_patterns 检查
         └── extract_path_literals → is_within_workspace
```

---

## 设计要点

1. **正则快检（用户决策）**：与 `run_script_by_deno` 的 `ScriptValidator` 对称，零新依赖。已知局限（注释/字符串内 `os.system` 误判）与 Deno 版一致，通过 `// selfcheck:ignore-coverage` 与注释标注。虚拟环境缺包天然拦截未授权第三方库（预装白名单是本工具第一道"依赖隔离"，validator 是第二道"恶意模式"防线）——两者互补。
2. **import 检查用"禁止黑名单"而非"允许白名单"**：Deno 版因无缺失机制，必须用白名单；Python venv 天然缺包拦截，故 Python 侧更适合**黑名单**（禁止危险标准库模块 os/subprocess/socket/importlib/pty/ctypes 等），普通第三方库交给 venv 缺包兜底，避免"校验器白名单 + venv 白名单"两套名单脱节难维护（符合用户"避免多套状态副本"的偏好）。
   - 但仍保留一条硬性：危险标准库模块即使预装也不可用——它们可能存在于系统 python 的 site-packages？——venv 隔离下系统库不可见，仅 venv 预装机可见，因此黑名单主要防御"白名单库的传递依赖或未来意外入机"。设计上黑名单为**防御纵深**，真正的边界是 venv 预装集合。
3. **路径边界复用**：`is_within_workspace` / `extract_path_literals` 逻辑与 Deno validator 相同，复用 `resolve_workspace_path`（`shared::schema::artifact`）。但注意 Deno 版禁止 `open()` 越权是通用路径检查，Python 的 `open()` 同样内置，故沿用通用路径边界即可，无需特判 `open`。
4. **扩展名限 `.py`**：`ALLOWED_SCRIPT_EXTENSIONS = ["py"]`，复用 resolve_script_path 的扩展名校验模式。
5. **正则构造**：`LazyLock<Regex>` 编译一次，同 Deno validator；`expect("内置正则不会编译失败")`。

---

## 设计决策记录

- 复用：`resolve_workspace_path`（shared::schema::artifact）、正则 `LazyLock<Regex>` 模式、`is_within_workspace`/`extract_path_literals`/`extract_imports` 逻辑、注释性 `selfcheck:ignore-coverage`。
- 新建：`PythonValidator` + `PythonScriptPolicy`（黑名单策略）；import 策略从 Deno 的"白名单"改为 Python 的"黑名单"（见要点 2）。