//! run_skill_script（skill_script）单元测试（plan 26，ADR-035）。
//!
//! 按三 MUST 分测试族：
//! - MUST2 文件白名单：resolve_script（路径穿越 / 软链逃逸 / 一层深 / 不存在）
//! - MUST1 结构化 argv：command_for（uv/bash/swift 路由、参数形态、with 注入）
//! - MUST3 目录只读：run_command（CWD=workspace，产物落 workspace 非 skill 目录）
//! - 工具接口壳 + 默认策略放行（check_tool_allowed）

use crate::agent::external::skill::skill_script::{command_for, resolve_script, run_command, SkillScriptTool};
use crate::agent::external::skill::{loader, SkillManager};
use crate::agent::tool::Tool;
use crate::shared::schema::skill::{SkillMeta, SkillSource, SkillTrustLevel};

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;

/// 构造一份合法的基准 SkillMeta
fn valid_meta() -> SkillMeta {
    SkillMeta {
        name: "trae-pptx".into(),
        description: "PPT 处理。".into(),
        location: "/skills/trae-pptx/SKILL.md".into(),
        base_dir: "/skills/trae-pptx".into(),
        source: SkillSource::Tenant,
        trust: SkillTrustLevel::Medium,
        enabled: true,
        version: "1.0.0".into(),
        author: "user".into(),
        owner_user_id: 0.into(),
        visibility: crate::shared::schema::agent::Visibility::Tenant,
    }
}

fn manager_of(metas: Vec<SkillMeta>, max: usize) -> Arc<SkillManager> {
    Arc::new(SkillManager::new(metas, max))
}

/// 建独立临时目录（进程号 + 计数器防冲突），测试结束后清理
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "facai-skill-script-test-{}-{}-{}",
        tag,
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// ════════════════════════════════════════════════════════════════
// MUST2：文件白名单（resolve_script）
// ════════════════════════════════════════════════════════════════

#[test]
fn 白名单_拒绝路径穿越与不存在() {
    let base = temp_dir("whitelist");
    std::fs::create_dir_all(base.join("scripts")).unwrap();
    std::fs::write(base.join("scripts").join("ok.py"), "print('hi')").unwrap();

    assert!(resolve_script(&base, "ok.py").is_ok());
    assert!(resolve_script(&base, "../evil.py").is_err(), ".. 穿越应拒绝");
    assert!(resolve_script(&base, "sub/ok.py").is_err(), "子目录/多组件应拒绝");
    assert!(resolve_script(&base, "..").is_err(), ".. 应拒绝");
    assert!(resolve_script(&base, "missing.py").is_err(), "不存在应拒绝");
    assert!(resolve_script(&base, "").is_err(), "空名应拒绝");
}

#[test]
fn 白名单_拒绝软链逃逸() {
    let base = temp_dir("symlink");
    std::fs::create_dir_all(base.join("scripts")).unwrap();
    // 外部真实文件，经 scripts/link.py 软链指向
    let outside = temp_dir("symlink-outside");
    let outside_file = outside.join("target.py");
    std::fs::write(&outside_file, "print('x')").unwrap();
    std::os::unix::fs::symlink(&outside_file, base.join("scripts").join("link.py")).unwrap();

    assert!(
        resolve_script(&base, "link.py").is_err(),
        "canonicalize 后位于 scripts 之外应拒绝（防软链逃逸）"
    );
}

// ════════════════════════════════════════════════════════════════
// MUST1：结构化 argv（command_for）
// ════════════════════════════════════════════════════════════════

fn p(path: &str) -> PathBuf {
    PathBuf::from(path)
}

#[test]
fn argv_python_uv_run_with() {
    let r = command_for(
        &p("/skills/trae-pptx/scripts/a.py"),
        &["in.pptx".into(), "out.json".into()],
        Some("python-pptx"),
    )
    .unwrap();
    assert_eq!(r.program, "uv");
    assert_eq!(
        r.argv,
        vec![
            "run".to_string(),
            "--with".to_string(),
            "python-pptx".to_string(),
            "/skills/trae-pptx/scripts/a.py".to_string(),
            "in.pptx".to_string(),
            "out.json".to_string()
        ]
    );
}

#[test]
fn argv_bash_直跑_无with() {
    let r = command_for(
        &p("/skills/x/scripts/x.sh"),
        &["--pages".into(), "1,3".into()],
        None,
    )
    .unwrap();
    assert_eq!(r.program, "bash");
    assert_eq!(
        r.argv,
        vec![
            "/skills/x/scripts/x.sh".to_string(),
            "--pages".to_string(),
            "1,3".to_string()
        ]
    );
}

#[test]
fn argv_with拒绝注入形态() {
    // with 含非包名字符 → 拒绝
    assert!(command_for(&p("a.py"), &[], Some("a;b")).is_err());
    assert!(command_for(&p("a.py"), &[], Some("x --evil")).is_err());
}

#[test]
fn argv_透传参数作为普通位置参数_不进命令字符串() {
    // "; rm -rf /" 作为透传参数 → 原样作为一条位置参数，不被解释为 shell
    let evil = "\"; rm -rf /\"";
    let r = command_for(&p("/s/a.sh"), &[evil.into()], None).unwrap();
    assert_eq!(r.argv.last().unwrap(), evil);
}

#[test]
fn argv_拒绝未知扩展名() {
    assert!(command_for(&p("t.txt"), &[], None).is_err());
    assert!(command_for(&p("noext"), &[], None).is_err());
}

// ════════════════════════════════════════════════════════════════
// MUST3：目录只读（run_command，CWD=workspace）
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn 执行_产物落workspace而非skill目录() {
    let base = temp_dir("run");
    std::fs::create_dir_all(base.join("scripts")).unwrap();
    std::fs::write(base.join("scripts").join("w.sh"), "echo 'B1' > out.json; echo done").unwrap();
    let ws = temp_dir("run-ws");

    let routed = command_for(&base.join("scripts").join("w.sh"), &[], None).unwrap();
    let out = run_command(&routed, &ws).await.unwrap();

    assert!(out.contains("done"));
    assert!(ws.join("out.json").exists(), "相对路径产物应落 workspace");
    assert!(
        !base.join("out.json").exists(),
        "技能目录应保持只读（不应出现 out.json）：{}",
        base.display()
    );
}

#[tokio::test]
async fn 执行_脚本失败_返回含stderr错误() {
    let base = temp_dir("runfail");
    std::fs::create_dir_all(base.join("scripts")).unwrap();
    std::fs::write(base.join("scripts").join("fail.sh"), "echo boom >&2; exit 3").unwrap();
    let ws = temp_dir("runfail-ws");

    let routed = command_for(&base.join("scripts").join("fail.sh"), &[], None).unwrap();
    let err = run_command(&routed, &ws).await.unwrap_err();
    assert!(err.to_string().contains("boom"), "失败应带回 stderr：{err}");
}

// ════════════════════════════════════════════════════════════════
// 工具接口壳
// ════════════════════════════════════════════════════════════════

#[test]
fn 工具名称与只读_schema() {
    let tool = SkillScriptTool::from_names(vec!["trae-pptx".into()]);
    assert_eq!(tool.name(), "run_skill_script");
    assert!(!tool.read_only(), "可能写产物，串行调度");
    assert!(!tool.is_terminal());
    let schema = tool.schema();
    let enum_list = schema["properties"]["skill"]["enum"].as_array().unwrap();
    assert_eq!(enum_list[0], json!("trae-pptx"));
    assert!(schema["required"].as_array().unwrap().contains(&json!("skill")));
    assert!(schema["required"].as_array().unwrap().contains(&json!("script")));
}

#[tokio::test]
async fn 工具_未接线与缺参数返回错误() {
    let tool = SkillScriptTool::from_names(vec!["trae-pptx".into()]);
    let ctx = crate::agent::tool::ToolContext {
        session_id: "s1".into(),
        conversation_id: None,
        tenant_id: 1,
        user_id: 1,
        workspace: PathBuf::from("/tmp/ws"),
        batch: 0,
        turn: 0,
        skills: None,
    };
    let no_ctx = tool.call(json!({"skill": "trae-pptx", "script": "a.py"}), &ctx).await;
    assert!(no_ctx.is_error, "未接线应报错");
    let no_arg = tool.call(json!({}), &ctx).await;
    assert!(no_arg.is_error, "缺参数应报错");
}

#[tokio::test]
async fn 工具_真实技能脚本端到端执行() {
    let root = temp_dir("e2e");
    std::fs::create_dir_all(root.join("trae-pptx").join("scripts")).unwrap();
    std::fs::write(
        root.join("trae-pptx").join("SKILL.md"),
        "---\nname: trae-pptx\ndescription: PPT。\n---\n正文",
    )
    .unwrap();
    std::fs::write(root.join("trae-pptx").join("scripts").join("hi.sh"), "echo HELLO_SKILL").unwrap();

    let scanned = loader::scan_all_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);
    let tool = SkillScriptTool::new(&manager);

    let ctx = crate::agent::tool::ToolContext {
        session_id: "s1".into(),
        conversation_id: None,
        tenant_id: 1,
        user_id: 1,
        workspace: root.join("ws"),
        batch: 0,
        turn: 0,
        skills: Some(manager),
    };
    std::fs::create_dir_all(&ctx.workspace).unwrap();

    let res = tool
        .call(json!({"skill": "trae-pptx", "script": "hi.sh"}), &ctx)
        .await;
    assert!(!res.is_error, "执行应成功：{}", res.content);
    assert!(res.content.contains("HELLO_SKILL"), "应返回脚本输出：{}", res.content);
}

#[tokio::test]
async fn 工具_嵌套技能目录_脚本定位到真实根() {
    // 模拟 zip 外层包装目录未剥离的历史数据：base_dir/trae-pptx/scripts/xxx.sh
    let root = temp_dir("e2e-nested");
    let outer = root.join("trae-pptx");
    std::fs::create_dir_all(outer.join("trae-pptx").join("scripts")).unwrap();
    std::fs::write(
        outer.join("trae-pptx").join("SKILL.md"),
        "---\nname: trae-pptx\ndescription: PPT。\n---\n正文",
    )
    .unwrap();
    std::fs::write(
        outer.join("trae-pptx").join("scripts").join("hi.sh"),
        "echo HELLO_NESTED",
    )
    .unwrap();
    std::fs::write(outer.join("source.json"), "{}").unwrap();

    // 用 DB 记录的 base_dir（外层，无 SKILL.md）构造 SkillMeta
    let mut meta = valid_meta();
    meta.base_dir = outer.to_string_lossy().into_owned();
    meta.location = outer.join("SKILL.md").to_string_lossy().into_owned();
    let manager = manager_of(vec![meta], 0);
    let tool = SkillScriptTool::new(&manager);

    let ctx = crate::agent::tool::ToolContext {
        session_id: "s1".into(),
        conversation_id: None,
        tenant_id: 1,
        user_id: 1,
        workspace: root.join("ws"),
        batch: 0,
        turn: 0,
        skills: Some(manager),
    };
    std::fs::create_dir_all(&ctx.workspace).unwrap();

    let res = tool
        .call(json!({"skill": "trae-pptx", "script": "hi.sh"}), &ctx)
        .await;
    assert!(!res.is_error, "嵌套技能脚本应执行成功：{}", res.content);
    assert!(res.content.contains("HELLO_NESTED"), "应返回脚本输出：{}", res.content);
}

// ════════════════════════════════════════════════════════════════
// 默认策略放行（check_tool_allowed）
// ════════════════════════════════════════════════════════════════

/// 构造已激活但未声明 allowed-tools 的 manager
async fn activated_manager_default(tag: &str) -> Arc<SkillManager> {
    let root = temp_dir(tag);
    std::fs::create_dir_all(root.join("trae-pptx")).unwrap();
    std::fs::write(
        root.join("trae-pptx").join("SKILL.md"),
        "---\nname: trae-pptx\ndescription: PPT。\n---\n正文",
    )
    .unwrap();
    let scanned = loader::scan_all_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);
    manager.activate("trae-pptx").unwrap();
    manager
}

#[tokio::test]
async fn 默认策略_激活后放行run_skill_script() {
    let manager = activated_manager_default("policy-default").await;
    assert!(
        manager.check_tool_allowed("run_skill_script", false).is_ok(),
        "未声明 allowed-tools 时默认放行 run_skill_script"
    );
    assert!(manager.check_tool_allowed("run_script_by_deno", false).is_ok());
}

#[tokio::test]
async fn 已声明清单_激活后一律放行() {
    let root = temp_dir("policy-declare");
    std::fs::create_dir_all(root.join("trae-pptx")).unwrap();
    std::fs::write(
        root.join("trae-pptx").join("SKILL.md"),
        "---\nname: trae-pptx\ndescription: PPT。\nallowed-tools: read_file\n---\n正文",
    )
    .unwrap();
    let scanned = loader::scan_all_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);
    manager.activate("trae-pptx").unwrap();

    // 当前配置：激活后不限制工具调用（allowed-tools 机制暂时屏蔽）
    assert!(manager.check_tool_allowed("read_file", true).is_ok(), "清单内放行");
    assert!(
        manager.check_tool_allowed("run_skill_script", false).is_ok(),
        "未声明到清单也放行（暂屏蔽）"
    );
}