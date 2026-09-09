# 步骤 5：单元测试与集成验证

> 文件：`src/test/unit/builtin_tools.rs`、`src/test/unit/python_tool.rs`
> 依赖：[步骤 4](./04-tool-and-register.md)（测试注册与工具行为）

---

## 目标

新增单元测试，验证：
1. 注册后工具数量增加，`run_python_script` 存在于注册表
2. `PythonValidator` 正确拒绝危险代码（`import os`、`import subprocess`、`eval` 等）
3. `PythonValidator` 正确放行合规代码（`import pandas`、`open("data.csv")` workspace 内路径）
4. `resolve_script_path` 正确拒绝 `.py` 外扩展名、越权路径
5. 手动验证：跑一个合法 pandas 读取 CSV 脚本，输出正确结果

---

## 模块结构

```
src/test/unit/
├── builtin_tools.rs    ← register_builtin_tools 注册数量断言更新 + 工具名称断言
└── python_tool.rs      ← PythonValidator、resolve_script_path、策略的单元测试
```

---

## 核心用例

`python_tool.rs` 单元测试：

```rust
use crate::agent::tool::builtin::python::PythonValidator;

#[test]
fn test_python_validator_deny_forbidden_imports() {
    let v = PythonValidator::new();
    let ws = std::path::Path::new("./test-workspace");
    // 禁止 os/subprocess/socket 导入
    assert!(v.validate("import os", ws).is_err());
    assert!(v.validate("import subprocess", ws).is_err());
    assert!(v.validate("import socket", ws).is_err());
    assert!(v.validate("import os.path", ws).is_err());  // 根模块匹配即拦截
}

#[test]
fn test_python_validator_deny_forbidden_api() {
    let v = PythonValidator::new();
    let ws = std::path::Path::new("./test-workspace");
    assert!(v.validate("eval(\"print(1)\")", ws).is_err());
    assert!(v.validate("exec(\"x = 1\")", ws).is_err());
    assert!(v.validate("__import__('os')", ws).is_err());
    assert!(v.validate("os.system('ls')", ws).is_err());
}

#[test]
fn test_python_validator_allow_allowed_imports() {
    let v = PythonValidator::new();
    let ws = std::path::Path::new("./test-workspace");
    // 白名单预装库——venv 缺包自然拦截，validator 放行
    assert!(v.validate("import pandas", ws).is_ok());
    assert!(v.validate("import numpy as np", ws).is_ok());
    assert!(v.validate("import pandas as pd\nimport requests", ws).is_ok());
}

#[test]
fn test_python_validator_allow_inside_path() {
    let v = PythonValidator::new();
    let ws = std::path::Path::new("./test-workspace");
    // ./ 开头且无.. → 放行
    assert!(v.validate(r#"with open("./data.csv", "r") as f: ..."#, ws).is_ok());
}

#[test]
fn test_python_validator_deny_outside_path() {
    let v = PythonValidator::new();
    let ws = std::path::Path::new("./test-workspace");
    // 绝对路径 / 穿越.. → 拒绝
    assert!(v.validate(r#"open("/etc/passwd", "r")"#, ws).is_err());
    assert!(v.validate(r#"open("../config.toml", "r")"#, ws).is_err());
}

#[test]
fn test_python_resolve_script_path() {
    let v = PythonValidator::new();
    let ws = std::path::Path::new("./test-workspace");
    // .py 且在 workspace → Ok
    assert!(v.resolve_script_path("script.py", ws).is_ok());
    // 非 .py → Err
    assert!(v.resolve_script_path("script.txt", ws).is_err());
    // ../ → Err
    assert!(v.resolve_script_path("../script.py", ws).is_err());
}
```

`builtin_tools.rs`——更新 `register_builtin_tools注册内置工具` 断言：

原 `assert_eq!(registry.len(), 14);` → `registry.len() += 1` → 15，断言工具名称含 "run_python_script"。

---

## 调用关系

```
cargo test --test python_tool
   ├─ test_python_validator_deny_forbidden_imports
   ├─ test_python_validator_deny_forbidden_api
   ├─ test_python_validator_allow_allowed_imports
   ├─ test_python_validator_allow_inside_path
   ├─ test_python_validator_deny_outside_path
   └─ test_python_resolve_script_path

cargo test --test builtin_tools
   └─ register_builtin_tools注册内置工具 → 断言工具数量 + name
```

---

## 设计要点

1. **纯单元测试，不依赖真实 venv**：PythonValidator 和 resolve_script_path 可纯 Rust 测试，无需跑真正的 python 子进程（仅验证逻辑）。
2. **仅测试静态校验，不测试 runner**：runner 在 `cargo test` 环境难测试且依赖真实 python；我们通过静态校验单元测试保证逻辑，runtime 留给手动验证。
3. **注册数量断言必须更新**：`builtin_tools` 的单元测试断言总工具数，新增一个工具必须 +1 否则测试 fail（代码评审与编码自检可发现）。
4. **测试覆盖边界情况**：路径穿越、绝对路径、内嵌于字符串/注释的危险模式误判（正则自然误判，单元测试文档化此局限）。

---

## 验收

- `cargo test --package fac-ai --test python_tool -- --nocapture` 全绿。
- `cargo test --package fac-ai --test builtin_tools` 全绿。
- 手动验证：用 `write_file` 落盘 `pandas` 读 CSV 脚本，`run_python_script` 成功执行并返回聚合结果。

---

## 集成测试

无新增集成测试；仅单元覆盖足够。若后续发现运行时问题再补充。