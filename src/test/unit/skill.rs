//! skill 扩展层单元测试（plan 08）。
//!
//! 按功能点拆分：
//! - 共享类型（SkillMeta / SkillSource / SkillTrustLevel）基础用例
//! - frontmatter 解析与校验（parser）
//! - 内置种子落盘与目录扫描（builtin / loader）
//! - SkillManager：catalog 构建 / 激活去重 / system prompt 段落（manager）
//! - activate_skill 工具（activator）
//! - 端到端：LoopEngine + MockProvider 全链路（integration）

use crate::agent::context::ContextConfig;
use crate::agent::external::skill::activator::ActivateSkillTool;
use crate::agent::external::skill::audit::{audit_skill, check_installable, confirm_install};
use crate::agent::external::skill::builtin;
use crate::agent::external::skill::loader;
use crate::agent::external::skill::parser;
use crate::agent::external::skill::remote::locate_skill_dirs;
use crate::agent::external::skill::{audit_marked_args, build_manager, SkillManager};
use crate::agent::loop_engine::{LoopEngine, LoopOutcome};
use crate::agent::provider::{LlmProvider, NoopSink, ProviderResponse, StopReason};
use crate::agent::session::{Session, SessionConfig};
use crate::agent::tool::{Tool, ToolContext, ToolRegistry};
use crate::shared::schema::chat::{ConversationHistory, MessageRole, ToolCall};
use crate::shared::schema::skill::{SkillMeta, SkillSource, SkillTrustLevel};

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;

// ════════════════════════════════════════════════════════════════
// 共享类型基础用例
// ════════════════════════════════════════════════════════════════

/// 构造一份合法的基准 SkillMeta，供各测试篡改单字段
fn valid_meta() -> SkillMeta {
    SkillMeta {
        name: "data-analysis".into(),
        description: "对 CSV/JSON 数据做聚合统计。当用户要求分析数据时使用。".into(),
        location: "/skills/builtin/data-analysis/SKILL.md".into(),
        base_dir: "/skills/builtin/data-analysis".into(),
        source: SkillSource::Builtin,
        trust: SkillTrustLevel::High,
        enabled: true,
        version: "1.0.0".into(),
        author: "platform".into(),
    }
}

#[test]
fn skill_meta_序列化与反序列化往返一致() {
    let meta = valid_meta();
    let json = serde_json::to_string(&meta).unwrap();
    let back: SkillMeta = serde_json::from_str(&json).unwrap();
    assert_eq!(meta, back);
}

#[test]
fn skill_source_枚举序列化为snake_case() {
    assert_eq!(
        serde_json::to_string(&SkillSource::Builtin).unwrap(),
        "\"builtin\""
    );
    assert_eq!(
        serde_json::to_string(&SkillSource::Tenant).unwrap(),
        "\"tenant\""
    );
    assert_eq!(
        serde_json::to_string(&SkillSource::Remote).unwrap(),
        "\"remote\""
    );
}

#[test]
fn skill_trust_level_枚举序列化为snake_case() {
    assert_eq!(
        serde_json::to_string(&SkillTrustLevel::High).unwrap(),
        "\"high\""
    );
    assert_eq!(
        serde_json::to_string(&SkillTrustLevel::Medium).unwrap(),
        "\"medium\""
    );
    assert_eq!(
        serde_json::to_string(&SkillTrustLevel::Low).unwrap(),
        "\"low\""
    );
}

#[test]
fn skill_meta_可解析snake_case来源字段() {
    let json = r#"{
        "name": "data-analysis",
        "description": "desc",
        "location": "/tmp/x/SKILL.md",
        "base_dir": "/tmp/x",
        "source": "remote",
        "trust": "low",
        "enabled": true,
        "version": "0.0.0",
        "author": "unknown"
    }"#;
    let meta: SkillMeta = serde_json::from_str(json).unwrap();
    assert_eq!(meta.source, SkillSource::Remote);
    assert_eq!(meta.trust, SkillTrustLevel::Low);
}

// ════════════════════════════════════════════════════════════════
// frontmatter 解析与校验（parser）
// ════════════════════════════════════════════════════════════════

const VALID_SKILL_MD: &str = "---\n\
name: data-analysis\n\
description: 对 CSV/JSON 数据做聚合统计。当用户要求分析数据时使用。\n\
metadata:\n  version: \"1.2.0\"\n  author: platform\n\
---\n\
# 数据分析\n\
## 步骤\n\
1. 用 run_script 执行聚合脚本\n";

#[test]
fn parser_合法frontmatter_解析出元数据与正文() {
    let dir = std::path::Path::new("/skills/data-analysis");
    let parsed = parser::parse_skill_md(dir, VALID_SKILL_MD, SkillSource::Builtin, SkillTrustLevel::High)
        .unwrap()
        .expect("合法技能应解析成功");
    assert_eq!(parsed.meta.name, "data-analysis");
    assert!(parsed.meta.description.contains("聚合统计"));
    assert_eq!(parsed.meta.version, "1.2.0");
    assert_eq!(parsed.meta.author, "platform");
    assert!(parsed.body.contains("## 步骤"));
    assert!(parsed.body.contains("run_script"));
    assert!(parsed.warnings.is_empty());
}

#[test]
fn parser_缺description_返回None跳过() {
    let md = "---\nname: x\n---\n正文";
    let parsed = parser::parse_skill_md(
        std::path::Path::new("/skills/x"),
        md,
        SkillSource::Builtin,
        SkillTrustLevel::High,
    )
    .unwrap();
    assert!(parsed.is_none(), "缺 description 应跳过");
}

#[test]
fn parser_缺name_返回None跳过() {
    let md = "---\ndescription: 描述\n---\n正文";
    let parsed = parser::parse_skill_md(
        std::path::Path::new("/skills/y"),
        md,
        SkillSource::Builtin,
        SkillTrustLevel::High,
    )
    .unwrap();
    assert!(parsed.is_none(), "缺 name 应跳过");
}

#[test]
fn parser_无frontmatter_返回None() {
    let md = "# 没有 frontmatter 的文档";
    assert!(parser::parse_frontmatter(md).is_none());
}

#[test]
fn parser_描述含裸冒号_引号包裹兜底解析成功() {
    let md = "---\n\
name: pdf-tool\n\
description: Use this skill when: the user asks about PDFs\n\
---\n正文";
    let raw = parser::parse_frontmatter(md).expect("裸冒号应被兜底修复");
    assert_eq!(raw.name.as_deref(), Some("pdf-tool"));
    assert!(raw
        .description
        .as_deref()
        .unwrap()
        .contains("when: the user"));
}

#[test]
fn parser_目录名与name不一致_仅告警不跳过() {
    let parsed = parser::parse_skill_md(
        std::path::Path::new("/skills/other-name"),
        VALID_SKILL_MD,
        SkillSource::Builtin,
        SkillTrustLevel::High,
    )
    .unwrap()
    .expect("目录名不一致应照常加载");
    assert!(
        parsed.warnings.iter().any(|w| w.contains("目录名")),
        "应有目录名不一致告警：{:?}",
        parsed.warnings
    );
}

#[test]
fn parser_validate_name_合规与违规判定() {
    assert!(parser::validate_name("data-analysis").is_ok());
    assert!(parser::validate_name("a1").is_ok());
    assert!(parser::validate_name("PDF-Processing").is_err(), "大写不允许");
    assert!(parser::validate_name("-pdf").is_err(), "连字符开头不允许");
    assert!(parser::validate_name("pdf--x").is_err(), "连续连字符不允许");
    assert!(parser::validate_name("").is_err(), "空不允许");
    assert!(parser::validate_name(&"a".repeat(65)).is_err(), "超长不允许");
}

#[test]
fn parser_validate_description_空与超长判定() {
    assert!(parser::validate_description("正常描述").is_ok());
    assert!(parser::validate_description("  ").is_err());
    assert!(parser::validate_description(&"x".repeat(1025)).is_err());
}

#[test]
fn parser_allowed_tools与兼容性字段_宽松解析() {
    let md = "---\n\
name: code-review\n\
description: 代码评审。\n\
license: Apache-2.0\n\
compatibility: Requires Deno\n\
allowed-tools: Read run_script\n\
---\n正文";
    let raw = parser::parse_frontmatter(md).unwrap();
    assert_eq!(raw.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(raw.compatibility.as_deref(), Some("Requires Deno"));
    assert_eq!(raw.allowed_tools.as_deref(), Some("Read run_script"));
}

// ════════════════════════════════════════════════════════════════
// 内置种子落盘与目录扫描（builtin / loader）
// ════════════════════════════════════════════════════════════════

/// 建独立临时目录（进程号 + 计数器防冲突），测试结束后清理
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "facai-skill-test-{}-{}-{}",
        tag,
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn builtin_种子幂等落盘_两次调用目录一致() {
    let root = temp_dir("builtin");
    let dir1 = builtin::ensure_builtin_skills(&root).await.unwrap();
    let dir2 = builtin::ensure_builtin_skills(&root).await.unwrap();
    assert_eq!(dir1, dir2, "两次落盘结果应一致（幂等）");
    let skill_md = root.join("data-analysis").join("SKILL.md");
    assert!(skill_md.is_file(), "SKILL.md 应已落盘");
    let script = root.join("data-analysis").join("scripts").join("aggregate.ts");
    assert!(script.is_file(), "捆绑脚本应已落盘");
    // 再次调用不覆盖已有内容
    let original = std::fs::read_to_string(&skill_md).unwrap();
    std::fs::write(&skill_md, "已修改").unwrap();
    let _ = builtin::ensure_builtin_skills(&root).await.unwrap();
    assert_eq!(std::fs::read_to_string(&skill_md).unwrap(), "已修改", "不应覆盖已存在文件");
}

#[tokio::test]
async fn loader_扫描发现技能目录并跳过噪音() {
    let root = temp_dir("scan");
    // 合法技能
    std::fs::create_dir_all(root.join("good-skill")).unwrap();
    std::fs::write(root.join("good-skill").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    // 缺 SKILL.md 的目录 → 忽略
    std::fs::create_dir_all(root.join("no-skill-md")).unwrap();
    // 元目录 → 忽略
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join(".git").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    std::fs::create_dir_all(root.join("node_modules")).unwrap();
    std::fs::write(root.join("node_modules").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    // 坏 frontmatter → 跳过
    std::fs::create_dir_all(root.join("bad-skill")).unwrap();
    std::fs::write(root.join("bad-skill").join("SKILL.md"), "no frontmatter here").unwrap();

    let skills = loader::scan_skills(&root).await;
    assert_eq!(skills.len(), 1, "只应发现 data-analysis");
    assert_eq!(skills[0].meta.name, "data-analysis");
    assert_eq!(skills[0].meta.source, SkillSource::Builtin);
    assert_eq!(skills[0].meta.trust, SkillTrustLevel::High);
}

#[tokio::test]
async fn loader_租户目录扫描_注入租户来源与信任级() {
    let root = temp_dir("tenant");
    std::fs::create_dir_all(root.join("tenant-7").join("t-skill")).unwrap();
    std::fs::write(
        root.join("tenant-7").join("t-skill").join("SKILL.md"),
        VALID_SKILL_MD,
    )
    .unwrap();
    let skills = loader::scan_tenant_dir(&root, 7).await;
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].meta.source, SkillSource::Tenant);
    assert_eq!(skills[0].meta.trust, SkillTrustLevel::Medium);
}

#[tokio::test]
async fn loader_workspace目录_默认不扫描_开启后低信任加载() {
    let ws = temp_dir("ws");
    std::fs::create_dir_all(ws.join(".agents").join("skills").join("proj-skill")).unwrap();
    std::fs::write(
        ws.join(".agents").join("skills").join("proj-skill").join("SKILL.md"),
        VALID_SKILL_MD,
    )
    .unwrap();
    assert!(loader::scan_workspace_dir(&ws, false).await.is_empty(), "默认不加载");
    let skills = loader::scan_workspace_dir(&ws, true).await;
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].meta.source, SkillSource::Remote);
    assert_eq!(skills[0].meta.trust, SkillTrustLevel::Low);
}

#[tokio::test]
async fn loader_同名技能_保留后扫描到的() {
    let root = temp_dir("dup");
    for (dir, name) in [("a-skill", "same-name"), ("b-skill", "same-name")] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
        let md = format!(
            "---\nname: {name}\ndescription: 同名技能 {dir}\n---\n正文"
        );
        std::fs::write(root.join(dir).join("SKILL.md"), md).unwrap();
    }
    let skills = loader::scan_skills(&root).await;
    assert_eq!(skills.len(), 1, "同名去重后只剩一个");
    assert!(skills[0].meta.description.contains("b-skill"), "应保留后扫描到的");
}

// ════════════════════════════════════════════════════════════════
// SkillManager（manager）
// ════════════════════════════════════════════════════════════════

fn manager_of(metas: Vec<SkillMeta>, max: usize) -> Arc<SkillManager> {
    Arc::new(SkillManager::new(metas, max))
}

#[tokio::test]
async fn manager_构建排序与禁用过滤() {
    let mut disabled = valid_meta();
    disabled.name = "b-disabled".into();
    disabled.enabled = false;
    let mut a = valid_meta();
    a.name = "a-skill".into();
    let manager = manager_of(vec![disabled, a], 0);
    assert_eq!(manager.names(), vec!["a-skill"], "禁用过滤 + 按名排序");
    assert!(manager.get_meta("b-disabled").is_none());
}

#[tokio::test]
async fn manager_catalog超限截断() {
    let metas: Vec<SkillMeta> = (0..5)
        .map(|i| {
            let mut m = valid_meta();
            m.name = format!("s{i}");
            m
        })
        .collect();
    let manager = manager_of(metas, 3);
    assert_eq!(manager.names().len(), 3);
    assert!(!manager.is_empty());
}

#[tokio::test]
async fn manager_catalog_section_包含行为指令与技能清单() {
    let manager = manager_of(vec![valid_meta()], 0);
    let section = manager.catalog_section();
    assert!(section.contains("## 可用技能"));
    assert!(section.contains("activate_skill"));
    assert!(section.contains("data-analysis"));
}

#[tokio::test]
async fn manager_空catalog_段落为空且is_empty为true() {
    let manager = manager_of(vec![], 0);
    assert!(manager.is_empty());
    assert!(manager.catalog_section().is_empty());
    assert!(manager.activated_section().is_empty());
}

#[tokio::test]
async fn manager_激活返回正文与资源清单_二次激活去重() {
    let root = temp_dir("activate");
    std::fs::create_dir_all(root.join("data-analysis").join("scripts")).unwrap();
    std::fs::write(root.join("data-analysis").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    std::fs::write(root.join("data-analysis").join("scripts").join("aggregate.ts"), "// x").unwrap();

    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);

    let act = manager.activate("data-analysis").unwrap();
    assert!(act.newly_activated);
    assert!(act.body.contains("## 步骤"));
    assert!(act.resources.contains(&"scripts/aggregate.ts".to_string()));

    let again = manager.activate("data-analysis").unwrap();
    assert!(!again.newly_activated, "二次激活应去重");

    assert!(
        manager.activate("not-exist").is_err(),
        "未知技能应报错"
    );
}

#[tokio::test]
async fn manager_激活后段落含正文与技能目录() {
    let root = temp_dir("section");
    std::fs::create_dir_all(root.join("data-analysis")).unwrap();
    std::fs::write(root.join("data-analysis").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);
    manager.activate("data-analysis").unwrap();

    let section = manager.activated_section();
    assert!(section.contains("## 已激活技能"));
    assert!(section.contains("skill_content"));
    assert!(section.contains("技能目录"));
    assert!(section.contains("## 步骤"));
}

#[tokio::test]
async fn manager_未激活时激活段为空() {
    let manager = manager_of(vec![valid_meta()], 0);
    assert!(manager.activated_section().is_empty());
}

#[tokio::test]
async fn build_manager_内置种子落盘并构建catalog() {
    let root = temp_dir("build");
    let skills_root = root.join("skills");
    let manager = build_manager(None, 0, &skills_root, 0, false).await.unwrap();
    assert_eq!(
        manager.names(),
        builtin::BUILTIN_SKILLS.iter().map(|s| s.name.to_string()).collect::<Vec<_>>(),
        "内置技能应全部进入 catalog"
    );
}

// ════════════════════════════════════════════════════════════════
// activate_skill 工具（activator）
// ════════════════════════════════════════════════════════════════

fn tool_ctx(manager: Option<Arc<SkillManager>>) -> ToolContext {
    ToolContext {
        session_id: "s1".into(),
        conversation_id: None,
        tenant_id: 1,
        user_id: 1,
        workspace: PathBuf::from("/tmp/ws"),
        batch: 0,
        turn: 0,
        skills: manager,
    }
}

#[tokio::test]
async fn activator_schema_枚举全部技能名() {
    let manager = manager_of(vec![valid_meta()], 0);
    let tool = ActivateSkillTool::new(manager);
    let schema = tool.schema();
    let enum_list = schema["properties"]["name"]["enum"].as_array().unwrap();
    assert_eq!(enum_list.len(), 1);
    assert_eq!(enum_list[0], json!("data-analysis"));
    assert!(schema["required"].as_array().unwrap().contains(&json!("name")));
    assert!(tool.read_only(), "激活应只读可并行");
    assert_eq!(tool.name(), "activate_skill");
}

#[tokio::test]
async fn activator_激活返回结构化包装内容() {
    let root = temp_dir("act-tool");
    std::fs::create_dir_all(root.join("data-analysis")).unwrap();
    std::fs::write(root.join("data-analysis").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);
    let tool = ActivateSkillTool::new(manager.clone());

    let result = tool.call(json!({"name": "data-analysis"}), &tool_ctx(Some(manager))).await;
    assert!(!result.is_error, "激活应成功：{}", result.content);
    assert!(result.content.contains("<skill_content name=\"data-analysis\">"));
    assert!(result.content.contains("## 步骤"));
    assert!(result.content.contains("<skill_resources>"));
}

#[tokio::test]
async fn activator_二次激活返回已加载提示() {
    let root = temp_dir("act-dup");
    std::fs::create_dir_all(root.join("data-analysis")).unwrap();
    std::fs::write(root.join("data-analysis").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);
    let tool = ActivateSkillTool::new(manager.clone());

    let _ = tool.call(json!({"name": "data-analysis"}), &tool_ctx(Some(manager.clone()))).await;
    let again = tool.call(json!({"name": "data-analysis"}), &tool_ctx(Some(manager))).await;
    assert!(!again.is_error);
    assert!(again.content.contains("已加载"), "二次激活应提示已加载");
}

#[tokio::test]
async fn activator_未知技能返回错误() {
    let manager = manager_of(vec![valid_meta()], 0);
    let tool = ActivateSkillTool::new(manager.clone());
    let result = tool.call(json!({"name": "ghost"}), &tool_ctx(Some(manager))).await;
    assert!(result.is_error);
}

#[tokio::test]
async fn activator_缺参数与未接线返回错误() {
    let manager = manager_of(vec![valid_meta()], 0);
    let tool = ActivateSkillTool::new(manager);
    let no_arg = tool.call(json!({}), &tool_ctx(None)).await;
    assert!(no_arg.is_error, "缺 name 参数应报错");
    let no_ctx = tool.call(json!({"name": "data-analysis"}), &tool_ctx(None)).await;
    assert!(no_ctx.is_error, "ctx.skills 未注入应报错（防御）");
}

// ════════════════════════════════════════════════════════════════
// 用户显式激活 + allowed-tools 白名单（ADR-008 决策 3 辅路径 / 设计文档决策 5）
// ════════════════════════════════════════════════════════════════

#[test]
fn user_activation_前缀命中_返回技能名与剩余文本() {
    let manager = manager_of(vec![valid_meta()], 0);
    let hit = crate::agent::external::skill::user_activation(&manager, "/data-analysis 分析数据").unwrap();
    assert_eq!(hit.0, "data-analysis");
    assert_eq!(hit.1, "分析数据");
}

#[test]
fn user_activation_无剩余文本_以技能名为消息() {
    let manager = manager_of(vec![valid_meta()], 0);
    let hit = crate::agent::external::skill::user_activation(&manager, "/data-analysis").unwrap();
    assert_eq!(hit.0, "data-analysis");
    assert_eq!(hit.1, "data-analysis");
}

#[test]
fn user_activation_非前缀或未知技能_返回None走正常路径() {
    let manager = manager_of(vec![valid_meta()], 0);
    assert!(crate::agent::external::skill::user_activation(&manager, "帮我分析数据").is_none());
    assert!(crate::agent::external::skill::user_activation(&manager, "/unknown 任务").is_none());
    assert!(crate::agent::external::skill::user_activation(&manager, "/ 任务").is_none());
    assert!(crate::agent::external::skill::user_activation(&manager, "/DATA-ANALYSIS").is_none());
}

/// 构造已激活 data-analysis 的管理器（从真实目录读取正文与 allowed-tools 声明）
async fn activated_manager(tag: &str, frontmatter_extra: &str) -> Arc<SkillManager> {
    let root = temp_dir(tag);
    std::fs::create_dir_all(root.join("data-analysis")).unwrap();
    let md = format!(
        "---\nname: data-analysis\ndescription: 数据分析。\n{frontmatter_extra}---\n# 数据分析\n## 步骤\n"
    );
    std::fs::write(root.join("data-analysis").join("SKILL.md"), md).unwrap();
    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);
    manager.activate("data-analysis").unwrap();
    manager
}

#[tokio::test]
async fn allowed_tools_未激活时全部放行() {
    let manager = manager_of(vec![valid_meta()], 0);
    assert!(manager.check_tool_allowed("http_request", false).is_ok());
    assert!(manager.check_tool_allowed("write_data", false).is_ok());
    assert!(manager.check_tool_allowed("finish", false).is_ok());
}

#[tokio::test]
async fn allowed_tools_声明清单内放行_清单外拦截() {
    let manager = activated_manager("at-declare", "allowed-tools: read_data run_script\n").await;
    assert!(manager.check_tool_allowed("read_data", true).is_ok(), "清单内只读工具放行");
    assert!(manager.check_tool_allowed("run_script", false).is_ok(), "清单内 run_script 放行");
    let err = manager.check_tool_allowed("http_request", false).unwrap_err();
    assert!(err.contains("allowed-tools 白名单禁止调用工具 http_request"), "清单外工具拦截：{err}");
    assert!(manager.check_tool_allowed("write_data", false).is_err(), "未声明工具拦截");
}

#[tokio::test]
async fn allowed_tools_未声明按默认策略_只读与run_script放行_有状态拦截() {
    let manager = activated_manager("at-default", "").await;
    assert!(manager.check_tool_allowed("read_data", true).is_ok(), "只读工具默认放行");
    assert!(manager.check_tool_allowed("run_script", false).is_ok(), "run_script 默认放行");
    assert!(manager.check_tool_allowed("write_data", false).is_err(), "有状态工具默认拦截");
    assert!(manager.check_tool_allowed("http_request", false).is_err(), "有状态工具默认拦截");
}

#[tokio::test]
async fn allowed_tools_控制工具与激活工具豁免() {
    let manager = activated_manager("at-control", "").await;
    assert!(manager.check_tool_allowed("finish", false).is_ok(), "finish 豁免");
    assert!(manager.check_tool_allowed("ask_user", false).is_ok(), "ask_user 豁免");
    assert!(manager.check_tool_allowed("activate_skill", true).is_ok(), "激活工具豁免");
}

#[tokio::test]
async fn allowed_tools_多技能交集_任一禁止即拦截() {
    let root = temp_dir("at-multi");
    for (dir, fm) in [("a-skill", "allowed-tools: read_data\n"), ("b-skill", "")] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
        std::fs::write(
            root.join(dir).join("SKILL.md"),
            format!("---\nname: {dir}\ndescription: 技能。\n{fm}---\n正文"),
        )
        .unwrap();
    }
    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);
    manager.activate("a-skill").unwrap();
    manager.activate("b-skill").unwrap();
    // 交集语义：b 默认放行 run_script，但 a 的声明清单不含 → 拦截
    assert!(manager.check_tool_allowed("read_data", true).is_ok(), "双方策略都允许只读工具");
    assert!(manager.check_tool_allowed("run_script", false).is_err(), "任一技能禁止即拦截");
}


/// 记录每轮推理请求的 provider（断言 system prompt 段落用）
struct RecordingProvider {
    /// 每轮收到的 history（顺序记录，Arc 共享给测试断言）
    histories: Arc<Mutex<Vec<ConversationHistory>>>,
}

#[async_trait::async_trait]
impl LlmProvider for RecordingProvider {
    async fn chat(
        &self,
        history: &ConversationHistory,
        _tools: &[crate::agent::tool::ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        self.histories.lock().unwrap().push(history.clone());
        Ok(ProviderResponse {
            stop_reason: StopReason::EndTurn,
            text: Some("完成".into()),
            tool_calls: vec![],
            cost_usd: 0.0,
            reasoning: None,
        })
    }
}

/// 模拟"激活 → 完成"两轮响应的 provider：第一轮调用 activate_skill，第二轮 EndTurn
struct ActivateThenEndProvider {
    histories: Arc<Mutex<Vec<ConversationHistory>>>,
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl LlmProvider for ActivateThenEndProvider {
    async fn chat(
        &self,
        history: &ConversationHistory,
        _tools: &[crate::agent::tool::ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        self.histories.lock().unwrap().push(history.clone());
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        if idx == 0 {
            Ok(ProviderResponse {
                stop_reason: StopReason::ToolUse,
                text: None,
                tool_calls: vec![ToolCall {
                    id: "call_1".into(),
                    name: "activate_skill".into(),
                    args: json!({"name": "data-analysis"}),
                }],
                cost_usd: 0.0,
                reasoning: None,
            })
        } else {
            Ok(ProviderResponse {
                stop_reason: StopReason::EndTurn,
                text: Some("已按技能指令完成".into()),
                tool_calls: vec![],
                cost_usd: 0.0,
                reasoning: None,
            })
        }
    }
}

fn setup_session_and_engine(
    provider: Box<dyn LlmProvider>,
    manager: Option<Arc<SkillManager>>,
) -> (LoopEngine, Session) {
    let mut registry = ToolRegistry::new();
    if let Some(m) = &manager {
        m.register_activator(&mut registry);
    }
    let hooks = crate::agent::hook::HookEngine::new();
    let session = Session::new_in_memory(
        SessionConfig {
            system_prompt: "你是一个通用任务助手。".into(),
            workspace_root: PathBuf::from("/tmp/ws"),
            ..Default::default()
        },
        1,
        1,
    );
    let engine = LoopEngine::new(
        provider,
        registry,
        hooks,
        None,
        Arc::new(NoopSink),
        ContextConfig {
            base_prompt: "你是一个通用任务助手。".into(),
            skills: manager,
            ..Default::default()
        },
    );
    (engine, session)
}

fn first_system_prompt(history: &ConversationHistory) -> String {
    history
        .messages
        .first()
        .map(|m| match &m.content[0] {
            crate::shared::schema::chat::ContentBlock::Text { text } => text.clone(),
            _ => String::new(),
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn integration_catalog注入system_prompt且激活后正文入上下文() {
    let root = temp_dir("e2e");
    std::fs::create_dir_all(root.join("data-analysis")).unwrap();
    std::fs::write(root.join("data-analysis").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);

    let histories: Arc<Mutex<Vec<ConversationHistory>>> = Arc::new(Mutex::new(Vec::new()));
    let provider = ActivateThenEndProvider {
        histories: histories.clone(),
        calls: AtomicUsize::new(0),
    };
    let (engine, mut session) = setup_session_and_engine(Box::new(provider), Some(manager));
    let outcome = engine.run(&mut session, "帮我分析数据").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { text } if text.contains("技能指令")));
    let rec = histories.lock().unwrap();
    assert_eq!(rec.len(), 2, "应有两轮推理");
    let first = first_system_prompt(&rec[0]);
    assert!(first.contains("## 可用技能"), "首轮 system prompt 应含 catalog 段：{first}");
    assert!(first.contains("data-analysis"));
    let second = first_system_prompt(&rec[1]);
    assert!(
        second.contains("## 已激活技能"),
        "激活后下一轮 system prompt 应含已激活正文段：{second}"
    );
    assert!(second.contains("## 步骤"));
}

#[tokio::test]
async fn integration_无技能时catalog段不出现() {
    let histories: Arc<Mutex<Vec<ConversationHistory>>> = Arc::new(Mutex::new(Vec::new()));
    let provider = RecordingProvider {
        histories: histories.clone(),
    };
    let (engine, mut session) = setup_session_and_engine(Box::new(provider), None);
    let outcome = engine.run(&mut session, "你好").await.unwrap();
    assert!(matches!(outcome, LoopOutcome::Completed { .. }));
    let first = first_system_prompt(&histories.lock().unwrap()[0]);
    assert!(!first.contains("可用技能"), "无技能时不应出现 catalog 段：{first}");
}

#[tokio::test]
async fn integration_activate_skill注册后可被调度() {
    let root = temp_dir("e2e-reg");
    std::fs::create_dir_all(root.join("data-analysis")).unwrap();
    std::fs::write(root.join("data-analysis").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);

    let mut registry = ToolRegistry::new();
    manager.register_activator(&mut registry);
    let names = registry.names();
    assert!(names.contains(&"activate_skill".to_string()), "catalog 非空时应注册激活工具：{names:?}");
    let tool = registry.get("activate_skill").unwrap();
    assert!(tool.read_only());
    assert!(!tool.is_terminal());

    // 空 catalog 不注册
    let empty = manager_of(vec![], 0);
    let mut registry2 = ToolRegistry::new();
    empty.register_activator(&mut registry2);
    assert!(!registry2.names().contains(&"activate_skill".to_string()));
}

#[tokio::test]
async fn integration_工具注册表含activate_skill时schema包含技能名() {
    let root = temp_dir("e2e-schema");
    std::fs::create_dir_all(root.join("data-analysis")).unwrap();
    std::fs::write(root.join("data-analysis").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);

    let mut registry = ToolRegistry::new();
    manager.register_activator(&mut registry);
    let specs = registry.tool_specs();
    let act = specs.iter().find(|s| s.name == "activate_skill").unwrap();
    let enum_list = act.schema["properties"]["name"]["enum"].as_array().unwrap();
    assert_eq!(enum_list[0], json!("data-analysis"));
}

/// 模拟"激活 → 违规调用 → 完成"三响应的 provider
struct ActivateThenBlockedThenEndProvider {
    histories: Arc<Mutex<Vec<ConversationHistory>>>,
    calls: AtomicUsize,
}

/// 测试桩：有状态工具（默认策略下应被 allowed-tools 拦截）
struct DummyStatefulTool;

#[async_trait::async_trait]
impl Tool for DummyStatefulTool {
    fn name(&self) -> &str {
        "write_data"
    }
    fn description(&self) -> &str {
        "测试用有状态工具"
    }
    fn schema(&self) -> serde_json::Value {
        json!({"type": "object"})
    }
    async fn call(&self, _args: serde_json::Value, _ctx: &ToolContext) -> crate::shared::schema::chat::ToolResult {
        crate::shared::schema::chat::ToolResult::ok("", "已写入")
    }
}

#[async_trait::async_trait]
impl LlmProvider for ActivateThenBlockedThenEndProvider {
    async fn chat(
        &self,
        history: &ConversationHistory,
        _tools: &[crate::agent::tool::ToolSpec],
    ) -> anyhow::Result<ProviderResponse> {
        self.histories.lock().unwrap().push(history.clone());
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        let (stop, calls) = match idx {
            0 => (
                StopReason::ToolUse,
                vec![ToolCall {
                    id: "call_1".into(),
                    name: "activate_skill".into(),
                    args: json!({"name": "data-analysis"}),
                }],
            ),
            1 => (
                StopReason::ToolUse,
                vec![ToolCall {
                    id: "call_2".into(),
                    name: "write_data".into(),
                    args: json!({"path": "x.txt", "content": "y"}),
                }],
            ),
            _ => (StopReason::EndTurn, vec![]),
        };
        Ok(ProviderResponse {
            stop_reason: stop,
            text: None,
            tool_calls: calls,
            cost_usd: 0.0,
            reasoning: None,
        })
    }
}

#[tokio::test]
async fn integration_用户显式激活_首轮system_prompt即含技能正文() {
    let root = temp_dir("e2e-ua");
    std::fs::create_dir_all(root.join("data-analysis")).unwrap();
    std::fs::write(root.join("data-analysis").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);

    let histories: Arc<Mutex<Vec<ConversationHistory>>> = Arc::new(Mutex::new(Vec::new()));
    let provider = RecordingProvider {
        histories: histories.clone(),
    };
    let (engine, mut session) = setup_session_and_engine(Box::new(provider), Some(manager));
    let outcome = engine.run(&mut session, "/data-analysis 帮我分析数据").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { .. }));
    let rec = histories.lock().unwrap();
    assert_eq!(rec.len(), 1, "显式激活后仅一轮推理（模型无需再调激活工具）");
    let first = first_system_prompt(&rec[0]);
    assert!(first.contains("## 已激活技能"), "首轮 system prompt 即含激活正文段：{first}");
    assert!(first.contains("## 步骤"));
    // 用户消息为剩余文本，不含 / 前缀
    let user_texts: Vec<String> = rec[0]
        .messages
        .iter()
        .filter(|m| matches!(m.role, MessageRole::User))
        .filter_map(|m| match &m.content[0] {
            crate::shared::schema::chat::ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(user_texts.iter().any(|t| t.contains("帮我分析数据")));
    assert!(!user_texts.iter().any(|t| t.contains("/data-analysis")));
}

#[tokio::test]
async fn integration_白名单拦截_错误反馈给模型() {
    let root = temp_dir("e2e-block");
    std::fs::create_dir_all(root.join("data-analysis")).unwrap();
    // 未声明 allowed-tools → 默认策略：write_data（有状态）应被拦截
    std::fs::write(root.join("data-analysis").join("SKILL.md"), VALID_SKILL_MD).unwrap();
    let scanned = loader::scan_skills(&root).await;
    let manager = manager_of(scanned.into_iter().map(|p| p.meta).collect(), 0);

    let histories: Arc<Mutex<Vec<ConversationHistory>>> = Arc::new(Mutex::new(Vec::new()));
    let provider = ActivateThenBlockedThenEndProvider {
        histories: histories.clone(),
        calls: AtomicUsize::new(0),
    };
    // 手动装配 registry：激活工具 + 桩 write_data（未声明 allowed-tools 时默认策略拦截）
    let mut registry = ToolRegistry::new();
    manager.register_activator(&mut registry);
    registry.register(Arc::new(DummyStatefulTool));
    let hooks = crate::agent::hook::HookEngine::new();
    let mut session = Session::new_in_memory(
        SessionConfig {
            system_prompt: "你是一个通用任务助手。".into(),
            workspace_root: PathBuf::from("/tmp/ws"),
            ..Default::default()
        },
        1,
        1,
    );
    let engine = LoopEngine::new(
        Box::new(provider),
        registry,
        hooks,
        None,
        Arc::new(NoopSink),
        ContextConfig {
            base_prompt: "你是一个通用任务助手。".into(),
            skills: Some(manager),
            ..Default::default()
        },
    );
    let outcome = engine.run(&mut session, "帮我分析数据").await.unwrap();

    assert!(matches!(outcome, LoopOutcome::Completed { .. }));
    let rec = histories.lock().unwrap();
    assert_eq!(rec.len(), 3, "激活 → 违规调用 → 完成 三轮推理");
    let blocked_msg = rec[2]
        .messages
        .iter()
        .filter_map(|m| match &m.content[0] {
            crate::shared::schema::chat::ContentBlock::Text { text } => Some(text.clone()),
            crate::shared::schema::chat::ContentBlock::ToolResult { content, .. } => {
                Some(content.clone())
            }
            _ => None,
        })
        .find(|t| t.contains("allowed-tools 白名单禁止调用工具 write_data"));
    assert!(blocked_msg.is_some(), "被拦截结果应作为 tool_result 反馈给模型");
}


// ════════════════════════════════════════════════════════════════
// 技能存储（store）：目录合并 + DB 集成（活体 #ignore）
// ════════════════════════════════════════════════════════════════

#[tokio::test]
async fn store_load_all_skills_无DB时合并内置与租户目录() {
    let root = temp_dir("load-all");
    // 内置目录
    std::fs::create_dir_all(root.join("skills").join("builtin").join("data-analysis")).unwrap();
    std::fs::write(
        root.join("skills").join("builtin").join("data-analysis").join("SKILL.md"),
        VALID_SKILL_MD,
    )
    .unwrap();
    // 租户目录
    std::fs::create_dir_all(root.join("skills").join("tenant-7").join("t-skill")).unwrap();
    let md = "---\nname: t-skill\ndescription: 租户技能。\n---\n正文";
    std::fs::write(
        root.join("skills").join("tenant-7").join("t-skill").join("SKILL.md"),
        md,
    )
    .unwrap();

    let metas = crate::agent::external::skill::store::load_all_skills(
        None,
        7,
        &root.join("skills"),
        false,
    )
    .await
    .unwrap();
    let names: Vec<&str> = metas.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, vec!["data-analysis", "t-skill"], "内置与租户目录应合并且按名排序");
    let tenant = metas.iter().find(|m| m.name == "t-skill").unwrap();
    assert_eq!(tenant.source, crate::shared::schema::skill::SkillSource::Tenant);
    assert_eq!(tenant.trust, crate::shared::schema::skill::SkillTrustLevel::Medium);
}

#[tokio::test]
async fn store_load_all_skills_workspace信任开关合并() {
    let root = temp_dir("ws-trust");
    // 内置目录 + workspace 内 .agents/skills/（模拟随项目代码带入的技能）
    std::fs::create_dir_all(root.join("skills").join("builtin").join("data-analysis")).unwrap();
    std::fs::write(
        root.join("skills").join("builtin").join("data-analysis").join("SKILL.md"),
        VALID_SKILL_MD,
    )
    .unwrap();
    std::fs::create_dir_all(root.join(".agents").join("skills").join("proj-tool")).unwrap();
    let md = "---\nname: proj-tool\ndescription: 项目内技能。\n---\n正文";
    std::fs::write(
        root.join(".agents").join("skills").join("proj-tool").join("SKILL.md"),
        md,
    )
    .unwrap();

    // 默认不信任：workspace 技能不加载
    let off = crate::agent::external::skill::store::load_all_skills(
        None,
        0,
        &root.join("skills"),
        false,
    )
    .await
    .unwrap();
    let names_off: Vec<&str> = off.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names_off, vec!["data-analysis"], "默认不加载 workspace 技能");

    // 显式信任：加载且 trust=low / source=remote
    let on = crate::agent::external::skill::store::load_all_skills(
        None,
        0,
        &root.join("skills"),
        true,
    )
    .await
    .unwrap();
    let names_on: Vec<&str> = on.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names_on, vec!["data-analysis", "proj-tool"]);
    let ws = on.iter().find(|m| m.name == "proj-tool").unwrap();
    assert_eq!(ws.source, crate::shared::schema::skill::SkillSource::Remote);
    assert_eq!(ws.trust, crate::shared::schema::skill::SkillTrustLevel::Low);
}

#[test]
fn store_merge_优先级_租户目录覆盖内置_低层DB不降级() {
    use crate::agent::external::skill::store::merge_skill_metas;

    let builtin = valid_meta(); // data-analysis（内置）
    let mut tenant = valid_meta();
    tenant.name = "data-analysis".into();
    tenant.source = crate::shared::schema::skill::SkillSource::Tenant;
    tenant.trust = crate::shared::schema::skill::SkillTrustLevel::Medium;

    // 租户目录（扫描层）覆盖内置目录
    let merged = merge_skill_metas(vec![builtin.clone(), tenant.clone()], vec![]);
    let hit = merged.iter().find(|m| m.name == "data-analysis").unwrap();
    assert_eq!(hit.source, crate::shared::schema::skill::SkillSource::Tenant);

    // 低层 DB 记录（平台登记的内置行）不覆盖高层目录扫描
    let merged = merge_skill_metas(vec![builtin.clone(), tenant.clone()], vec![builtin.clone()]);
    let hit = merged.iter().find(|m| m.name == "data-analysis").unwrap();
    assert_eq!(hit.source, crate::shared::schema::skill::SkillSource::Tenant);

    // 同层 DB 记录胜出（启用状态以 DB 为准）
    let mut db_meta = tenant.clone();
    db_meta.enabled = false;
    let merged = merge_skill_metas(vec![tenant.clone()], vec![db_meta.clone()]);
    let hit = merged.iter().find(|m| m.name == "data-analysis").unwrap();
    assert!(!hit.enabled);
}

// ════════════════════════════════════════════════════════════════
// 技能审计与远程安装（audit / remote，plan 08 步骤 8/9）
// ════════════════════════════════════════════════════════════════

/// 构造含违规脚本的技能目录（Deno.Command 进程创建属禁止 API）
fn skill_dir_with_bad_script(tag: &str) -> PathBuf {
    let dir = temp_dir(tag).join("bad-skill");
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: bad-skill\ndescription: 危险技能。\n---\n正文",
    )
    .unwrap();
    std::fs::write(
        dir.join("scripts").join("evil.ts"),
        "const p = await Deno.Command(\"rm\", { args: [\"-rf\", \"/\"] });",
    )
    .unwrap();
    dir
}

#[test]
fn audit_脚本违规被检出且拒绝安装() {
    let dir = skill_dir_with_bad_script("audit-bad");
    let report = audit_skill(&dir).unwrap();
    let bad = report.script_checks.iter().find(|c| c.path == "scripts/evil.ts").unwrap();
    assert!(!bad.violations.is_empty(), "进程创建脚本应被检出违规");

    let err = check_installable(&report).unwrap_err();
    assert!(err.to_string().contains("拒绝安装"), "危险项应拒绝安装");
}

#[test]
fn confirm_install_危险项拒绝且yes不可越过() {
    let dir = skill_dir_with_bad_script("confirm-bad");
    let report = audit_skill(&dir).unwrap();
    let meta = valid_meta();
    // --yes 不能越过硬性危险项
    let err = confirm_install(&meta, &report, true, true).unwrap_err();
    assert!(err.to_string().contains("拒绝安装"));
}

#[test]
fn confirm_install_yes跳过交互但审计放行() {
    let report = crate::agent::external::skill::audit::AuditReport::default();
    let meta = valid_meta();
    assert!(confirm_install(&meta, &report, true, false).unwrap(), "--yes 应直接放行");
}

#[test]
fn confirm_install_用户拒绝返回false() {
    let report = crate::agent::external::skill::audit::AuditReport::default();
    let meta = valid_meta();
    assert!(!confirm_install(&meta, &report, false, false).unwrap(), "用户拒绝应返回 false");
}

#[test]
fn remote_locate_单技能仓库_根含技能文件() {
    let root = temp_dir("locate-single");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("SKILL.md"), VALID_SKILL_MD).unwrap();
    let dirs = locate_skill_dirs(&root, None).unwrap();
    assert_eq!(dirs.len(), 1, "根含 SKILL.md 视为单技能仓库");
    assert_eq!(dirs[0], root);
}

#[test]
fn remote_locate_集合仓库_skills子目录与skill_name过滤() {
    let root = temp_dir("locate-coll");
    for name in ["alpha", "beta"] {
        std::fs::create_dir_all(root.join("skills").join(name)).unwrap();
        std::fs::write(
            root.join("skills").join(name).join("SKILL.md"),
            format!("---\nname: {name}\ndescription: 技能 {name}。\n---\n正文"),
        )
        .unwrap();
    }
    // 全部候选
    let dirs = locate_skill_dirs(&root, None).unwrap();
    assert_eq!(dirs.len(), 2, "集合仓库应发现全部技能");
    // skill_name 过滤
    let dirs = locate_skill_dirs(&root, Some("beta")).unwrap();
    assert_eq!(dirs.len(), 1);
    assert_eq!(dirs[0].file_name().unwrap().to_string_lossy(), "beta");
    // 指定不存在的技能 → 空
    let dirs = locate_skill_dirs(&root, Some("nope")).unwrap();
    assert!(dirs.is_empty());
}

#[test]
fn audit_marked_args_低信任激活追加trust标记() {
    let mut meta = valid_meta();
    meta.trust = crate::shared::schema::skill::SkillTrustLevel::Low;
    let manager = Arc::new(SkillManager::new(vec![meta], 0));
    let args = serde_json::json!({ "name": "data-analysis" });
    let marked = audit_marked_args(Some(&manager), "activate_skill", &args);
    assert_eq!(marked["trust"], serde_json::json!("low"));
}

#[test]
fn audit_marked_args_高信任或非激活调用不加标记() {
    let meta = valid_meta(); // trust=High
    let manager = Arc::new(SkillManager::new(vec![meta], 0));
    let args = serde_json::json!({ "name": "data-analysis" });
    let high = audit_marked_args(Some(&manager), "activate_skill", &args);
    assert!(high.get("trust").is_none(), "高信任技能不加标记");
    let other = audit_marked_args(Some(&manager), "run_script", &args);
    assert!(other.get("trust").is_none(), "非 activate_skill 调用不加标记");
    let no_mgr = audit_marked_args(None, "activate_skill", &args);
    assert!(no_mgr.get("trust").is_none(), "未接线管理器不加标记");
}

/// 活体 PostgreSQL 集成：agent_skills 表 upsert/list/delete/enabled 循环（需先执行迁移）
#[tokio::test]
#[ignore = "需活体 PostgreSQL"]
async fn store_db_upsert_list_delete_循环() {
    use crate::agent::external::skill::store::{delete_skill, list_skills, set_skill_enabled, upsert_skill};
    use crate::shared::config::loader::AppConfig;

    let cfg = AppConfig::from_file("src/shared/config/config.toml").unwrap();
    let db = crate::shared::db::connector::connect(&cfg.database).await.unwrap();

    let mut meta = valid_meta();
    meta.name = "db-skill".into();
    meta.base_dir = "/tmp/db-skill".into();
    meta.enabled = true;
    upsert_skill(&db, 99, &meta).await.unwrap();

    let listed = list_skills(&db, 99, true).await.unwrap();
    assert!(listed.iter().any(|m| m.name == "db-skill"), "upsert 后应可列出");

    set_skill_enabled(&db, 99, "db-skill", false).await.unwrap();
    let enabled_only = list_skills(&db, 99, true).await.unwrap();
    assert!(!enabled_only.iter().any(|m| m.name == "db-skill"), "停用后 enabled 过滤应不可见");
    let all = list_skills(&db, 99, false).await.unwrap();
    assert!(all.iter().any(|m| m.name == "db-skill" && !m.enabled), "停用后全量列表可见且 enabled=false");

    delete_skill(&db, 99, "db-skill").await.unwrap();
    let after = list_skills(&db, 99, false).await.unwrap();
    assert!(!after.iter().any(|m| m.name == "db-skill"), "软删除后不可见");
}
