//! Python 脚本运行时单元测试（ADR-041）
//!
//! 覆盖 [`PythonValidator`] 与 [`PythonScriptPolicy`] 的纯逻辑：
//! - 禁止危险模块 import（os/subprocess/socket/...）
//! - 禁止动态执行/环境 API（eval/exec/os.system/...）
//! - 放行白名单预装库（pandas/numpy/...）
//! - 越权路径拒绝 / workspace 内路径放行
//! - `resolve_script_path` 扩展名与越界校验
//!
//! runner 依赖真实 python 环境，留作手动运行验证，不在单元测试中跑。

use std::path::Path;

use crate::agent::tool::builtin::python::PythonValidator;

/// 构造测试用 workspace 根（纯词法，无需真实目录）
fn test_workspace() -> &'static Path {
    Path::new("./test-workspace")
}

// ── 禁止危险模块 import ──

#[test]
fn python_validator_拒绝禁止的危险模块导入() {
    let v = PythonValidator::new();
    let ws = test_workspace();
    assert!(v.validate("import os", ws).is_err(), "os 应被拒绝");
    assert!(v.validate("import subprocess", ws).is_err(), "subprocess 应被拒绝");
    assert!(v.validate("import socket", ws).is_err(), "socket 应被拒绝");
    assert!(v.validate("import os.path", ws).is_err(), "os.path 根模块 os 应被拒绝");
    assert!(v.validate("from os import system", ws).is_err(), "from os import 应被拒绝");
    assert!(v.validate("import ctypes", ws).is_err(), "ctypes 应被拒绝");
    assert!(v.validate("import pty", ws).is_err(), "pty 应被拒绝");
    assert!(v.validate("import importlib", ws).is_err(), "importlib 应被拒绝");
}

// ── 禁止动态执行 / 环境 API ──

#[test]
fn python_validator_拒绝动态执行与进程API() {
    let v = PythonValidator::new();
    let ws = test_workspace();
    assert!(v.validate("eval(\"1+1\")", ws).is_err(), "eval 应被拒绝");
    assert!(v.validate("exec(\"x=1\")", ws).is_err(), "exec 应被拒绝");
    assert!(v.validate("__import__('os')", ws).is_err(), "__import__ 应被拒绝");
    assert!(v.validate("compile('x=1', '<s>', 'exec')", ws).is_err(), "compile 应被拒绝");
    assert!(v.validate("globals()", ws).is_err(), "globals 应被拒绝");
    assert!(v.validate("os.system('ls')", ws).is_err(), "os.system 应被拒绝");
    assert!(v.validate("os.popen('ls')", ws).is_err(), "os.popen 应被拒绝");
}

// ── 放行合规代码 ──

#[test]
fn python_validator_放行白名单预装库() {
    let v = PythonValidator::new();
    let ws = test_workspace();
    assert!(v.validate("import pandas", ws).is_ok(), "pandas 应放行");
    assert!(v.validate("import numpy as np", ws).is_ok(), "numpy 应放行");
    assert!(v.validate("import pandas as pd\nimport requests", ws).is_ok(), "白名单多库应放行");
    // sys/resource 为解释器接口/资源边界，非危险模块，应放行（见 script_policy 注释）
    assert!(v.validate("import sys\nsys.stdout.write('hi')", ws).is_ok(), "sys 应放行");
    assert!(v.validate("import resource", ws).is_ok(), "resource 应放行");
}

#[test]
fn python_validator_放行workspace内相对路径() {
    let v = PythonValidator::new();
    let ws = test_workspace();
    assert!(
        v.validate("with open('./data.csv', 'r') as f: pass", ws).is_ok(),
        "workspace 内相对路径应放行"
    );
}

// ── 越权路径拒绝 ──

#[test]
fn python_validator_拒绝越权路径() {
    let v = PythonValidator::new();
    let ws = test_workspace();
    assert!(
        v.validate(r#"open("/etc/passwd", "r")"#, ws).is_err(),
        "绝对路径应被拒绝"
    );
    assert!(
        v.validate(r#"open("../config.toml", "r")"#, ws).is_err(),
        "上级穿越应被拒绝"
    );
}

// ── 预装白名单表（提示词事实源）──

#[test]
fn python_预装白名单包含文档图表库且标注导入名差异() {
    use crate::shared::policy::python::PY_PREINSTALL_TABLE;
    let names: Vec<&str> = PY_PREINSTALL_TABLE.iter().map(|(n, _)| *n).collect();
    // ADR-041 决策 3（2026-10-27 扩容）必须包含的库
    for pkg in ["jinja2", "matplotlib", "pillow", "python-pptx", "lxml", "XlsxWriter", "pydantic"] {
        assert!(names.contains(&pkg), "白名单缺少 {pkg}（需与 deploy.sh 同步）");
    }
    // 包名 ≠ 导入名的库必须带标注，否则提示词会教模型 import 不存在的模块
    let gloss = |pkg: &str| {
        PY_PREINSTALL_TABLE
            .iter()
            .find(|(n, _)| *n == pkg)
            .map(|(_, g)| *g)
            .unwrap_or("")
    };
    assert_eq!(gloss("pillow"), "PIL");
    assert_eq!(gloss("python-pptx"), "pptx");
    assert_eq!(gloss("XlsxWriter"), "xlsxwriter");
    assert_eq!(gloss("python-docx"), "docx");
}

// ── resolve_script_path 扩展名与越界 ──

#[test]
fn resolve_script_path_校验扩展名与越界() {
    let v = PythonValidator::new();
    let ws = test_workspace();
    assert!(v.resolve_script_path("script.py", ws).is_ok(), ".py 应通过");
    assert!(v.resolve_script_path("script.txt", ws).is_err(), "非 .py 应拒绝");
    assert!(v.resolve_script_path("../script.py", ws).is_err(), "越界应拒绝");
    assert!(
        v.resolve_script_path("/abs/script.py", ws).is_err(),
        "绝对路径越界应拒绝（不在 workspace 内）"
    );
}