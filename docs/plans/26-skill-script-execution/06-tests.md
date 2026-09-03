# 步骤 6：测试（单元 + 集成）

> 文件：`src/test/unit/skill_script_test.rs`（新增，`unit` 模块登记）+ `src/test/integration/` 登记
> 依赖：[步骤 5](./05-registration-policy.md)（完整链路可用）

---

## 目标

用测试把 ADR-035 的三条 MUST 固化为可回归断言：白名单路径、结构化 argv、目录只读；并验证 skill 激活默认策略放行。

---

## 模块结构

```
src/test/unit/skill_script_test.rs    ← 本步骤新增
src/test/unit/mod.rs                  ← 登记 `mod skill_script_test;`
src/test/integration/mod.rs            ← 按 test-rule 登记 1 条端到端用例
生产侧：src/agent/external/skill/skill_script.rs（被测实现）
```

> 依 test-rule.md：测试统一归口 `src/test/`，业务源码不散落测试；集成用例须在 `integration/mod.rs` 登记，否则无法编译执行。

---

## 核心定义（测试用例伪代码）

```rust
// ── MUST2：文件白名单 ──
#[test]
fn 白名单_拒绝路径穿越() {
    let base = tmp_skill_with("scripts/ok.py", "print('hi')");
    assert!(resolve_script(&base, "ok.py").is_ok());
    assert!(resolve_script(&base, "../evil.py").is_err());
    assert!(resolve_script(&base, "sub/ok.py").is_err());   // 一层深
    assert!(resolve_script(&base, "..").is_err());
    assert!(resolve_script(&base, "missing.py").is_err());
}

#[test]
fn 白名单_拒绝软链逃逸() {
    // scripts/link.py → 指向临时目录外文件，canonicalize 后越界 → Err
    std::os::unix::fs::symlink(outside_real, base.join("scripts/link.py")).unwrap();
    assert!(resolve_script(&base, "link.py").is_err());
}

// ── MUST1：结构化 argv（无 shell 拼接）──
#[test]
fn argv_python_uv_run() {
    let r = command_for(&p("scripts/a.py"), "a.py", &["in.pptx","out.json"].map(s), Some("python-pptx")).unwrap();
    assert_eq!(r.program, "uv");
    assert_eq!(r.argv, ["run","--with","python-pptx","<abs>/scripts/a.py","in.pptx","out.json"]);
}
#[test]
fn argv_bash_直跑() {
    let r = command_for(&p("x.sh"), "x.sh", &["--pages","1,3"], None).unwrap();
    assert_eq!(r.program, "bash");
    assert_eq!(r.argv, ["<abs>/x.sh","--pages","1,3"]);
}
#[test]
fn argv_with拒绝注入() {
    // "; rm -rf" 作为透传参数 → 作为普通位置参数存在，不抛、不进命令字符串
    let r = command_for(&p("a.sh"), "a.sh", &["\"; rm -rf /\""], None).unwrap();
    assert_eq!(r.argv.last().unwrap(), "\"; rm -rf /\"");
    // with 字段形态校验
    assert!(command_for(&p("a.py"), "a.py", &[], Some("a;b")).is_err());
}
#[test]
fn argv_拒绝未知扩展名() {
    assert!(command_for(&p("t.txt"), "t.txt", &[], None).is_err());
}

// ── 工具接口壳 ──
#[test]
fn 工具名称与只读() {
    let t = SkillScriptTool::from_names(vec!["pptx".into()]);   // 构造器规避私有字段
    assert_eq!(t.name(), "run_skill_script");
    assert!(!t.read_only());
    assert!(t.schema()["properties"]["skill"]["enum"].is_array());
}

// ── MUST3 目录只读：执行 CWD 为 workspace ──
#[test]
fn 执行_产物写workspace而非skill目录() {
    // 脚本写成相对路径 out.json → 落到 workspace；skill 目录内容不变
    let ws = tmp/ws; let base = tmp_skill_with("scripts/w.py", "import json,sys; json.dump({'ok':1},open('out.json','w'))");
    env SKILL_DIR=base; run_command(&command_for(base/scripts/w.py,...), &ws).await?;
    assert!(ws.join("out.json").exists());
    assert!(!base.join("out.json").exists());
}

// ── 默认策略放行（unit 直接构造 SkillManager）──
#[test]
fn 激活后默认策略放行run_skill_script() {
    let m = skill_manager_with_one_activated_skill();  // 构造 1 个已激活、未声明 allowed-tools 的技能
    assert!(m.check_tool_allowed("run_skill_script", false).is_ok());
    assert!(m.check_tool_allowed("run_script", false).is_ok());
}
```

集成用例（`integration/mod.rs` 登记）：构造含 `scripts/ok.py`（可无依赖）、写 `print('hi')` 的临时技能，装配 `SkillManager` 注入 `ToolContext.skills`，调用 `SkillScriptTool.call`，断言返回含 `hi` 且 `is_error == false`。

---

## 调用关系

测试直接调用同一文件内的可测单元：`skill_script::resolve_script`、`skill_script::command_for`、`skill_script::run_command`（为可单测，`#[cfg(test)]` 暴露给 `src/test/unit/`，或经 `pub(crate)` 辅助），以及 `SkillScriptTool`/`SkillManager.check_tool_allowed`——不依赖外部 service。

> 可见性约定：`resolve_script` / `command_for` / `run_command` 生产上为私有函数；若要被 `src/test/unit/` 直接调用，需标 `#[cfg(test)] pub(crate)` 辅助暴露（不改生产可见面）。这是「私有实现 + 可单测」的标准取舍。

---

## 设计要点

1. **按三 MUST 分测试族**：每条 MUST 独立断言，任一被破坏即单点定位，测试名即安全契约。
2. **软链逃逸单测**：`resolve_script` 的 canonicalize 双保险是 MUST2 最易回退的环节，必须专门覆盖。
3. **argv 断言精确到数组元素**：证明"参数作为独立 argv 元素、不在命令字符串里"，而非仅断言命令成功——防御「将来有人偷偷改回字符串拼接」。
4. **执行测试用无依赖脚本**：`print`/`json.dump` 脚本避免依赖 `uv` 下载，保证 CIO/离线也能跑（不引入网络）。
5. **集成须登记**：遵循 test-rule"integration/mod.rs 登记否则不编译"红线，并纳入 selfcheck 的 `cargo test skill_script` 过滤跑通。