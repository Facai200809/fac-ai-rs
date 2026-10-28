//! 策略清单单元测试（ADR-056）——覆盖 `shared/policy/` 各清单默认值 + 配置化覆盖辅助函数。
//!
//! **注意**不调用 `policy::init`：全局 `OnceLock` 寄存器为进程级，一旦写入会影响其余测试。
//! 故此处只验证「缺省回退硬编码默认值」与纯辅助函数 `strings_or` / `pairs_or` 的覆盖/回退逻辑。

use crate::shared::policy;
use crate::shared::policy::artifact::{
    ALLOWED_ARTIFACT_EXTENSIONS, is_allowed_artifact_extension, is_allowed_display_artifact_extension,
};
use crate::shared::policy::dependency::DependencyAllowlist;
use crate::shared::policy::python::PythonScriptPolicy;
use crate::shared::policy::script::{DENO_ALLOWED_SCRIPT_EXTENSIONS, PY_ALLOWED_SCRIPT_EXTENSIONS};
use crate::shared::policy::skill_import::{
    SKILL_IMPORT_EXTENSIONS, is_allowed_import_extension, should_skip,
};

#[test]
fn 缺省回退_各清单为硬编码默认值() {
    // 未 init 时全局寄存器为空，LazyLock 求值回退硬编码默认。
    assert!(policy::get().is_none());
    assert!(SKILL_IMPORT_EXTENSIONS.contains(&"pptx"));
    assert!(SKILL_IMPORT_EXTENSIONS.contains(&"jsx"));
    assert!(DENO_ALLOWED_SCRIPT_EXTENSIONS.contains(&"ts"));
    assert!(PY_ALLOWED_SCRIPT_EXTENSIONS.contains(&"py"));
    assert!(ALLOWED_ARTIFACT_EXTENSIONS.contains(&"md"));
    assert!(ALLOWED_ARTIFACT_EXTENSIONS.contains(&"pptx"));
}

#[test]
fn strings_or_覆盖与回退() {
    let default: &[&str] = &["a", "b"];
    // 无覆盖 → 默认
    assert_eq!(policy::strings_or(None, default), default);
    // 空覆盖 → 仍回退默认（避免误清空白名单）
    assert_eq!(policy::strings_or(Some(&[]), default), default);
    // 非空覆盖 → 使用覆盖值（辅助函数签名要求 &'static，此处显式 leak 测试样本）
    let over: &'static [String] = Box::leak(vec!["x".to_string()].into_boxed_slice());
    assert_eq!(policy::strings_or(Some(over), default), &["x"]);
}

#[test]
fn pairs_or_覆盖与回退() {
    let default: &[(&str, &str)] = &[("k", "v")];
    assert_eq!(policy::pairs_or(None, default), default);
    assert_eq!(policy::pairs_or(Some(&[]), default), default);
    let over: &'static [(String, String)] =
        Box::leak(vec![("p".to_string(), "g".to_string())].into_boxed_slice());
    assert_eq!(policy::pairs_or(Some(over), default), &[("p", "g")]);
}

#[test]
fn dependency_白名单判定() {
    let allowlist = DependencyAllowlist::new();
    assert!(allowlist.is_allowed("./local/mod.ts"));
    assert!(allowlist.is_allowed("jsr:@std/assert"));
    assert!(allowlist.is_allowed("node:fs"));
    assert!(allowlist.is_allowed("npm:pptxgenjs"));
    assert!(!allowlist.is_allowed("https://evil.example/x.ts"));
}

#[test]
fn python_策略默认禁项() {
    let p = PythonScriptPolicy::new();
    assert!(p.forbidden_imports.contains(&"os"));
    assert!(p.forbidden_imports.contains(&"subprocess"));
    assert!(p.forbidden_patterns.iter().any(|(re, _)| *re == r"\beval\s*\("));
}

#[test]
fn skill_import_白名单与跳过() {
    assert!(is_allowed_import_extension("md"));
    assert!(is_allowed_import_extension("pptx"));
    assert!(is_allowed_import_extension("csv"));
    assert!(!is_allowed_import_extension("exe"));
    assert!(should_skip("__MACOSX/._foo"));
    assert!(should_skip(".DS_Store"));
    assert!(should_skip("._resource"));
    assert!(!should_skip("notes.md"));
}

#[test]
fn artifact_写入侧与展示侧判定() {
    assert!(is_allowed_artifact_extension("report.md"));
    assert!(is_allowed_artifact_extension("DATA.JSON"));
    assert!(is_allowed_artifact_extension("script.ts"));
    assert!(!is_allowed_artifact_extension("a.exe"));
    // csv 于 2026-09-29 纳入白名单：既是常见数据产物，也是开放通道高频上传类型（ADR-044 派生展示侧）
    assert!(is_allowed_artifact_extension("data.csv"), "csv 应可写入");
    assert!(
        is_allowed_display_artifact_extension("data.csv"),
        "csv 非脚本类，展示侧同样放行"
    );
    // 脚本类可写但不上展示（ADR-044）
    assert!(!is_allowed_display_artifact_extension("script.ts"));
    assert!(is_allowed_display_artifact_extension("report.md"));
}