//! Skill 扩展层（plan 08，ADR-008）
//!
//! 依据 Agent Skills 开放标准（agentskills.io）实现：
//! - [`parser`]：SKILL.md frontmatter 解析与校验
//! - [`builtin`]：内置技能种子（幂等落盘）
//! - [`loader`]：技能目录扫描
//! - `SkillManager`（本模块）：catalog 持有 + 激活状态 + system prompt 段落生成
//! - [`activator`]：activate_skill 工具（Tool trait）
//! - [`skill_script`]：run_skill_script 工具（Tool trait，ADR-035）——执行技能 scripts/ 下捆绑脚本
//!
//! 依赖方向：agent → shared 单向；skill 元数据使用 `shared::schema::skill` 共享类型。

pub mod activator;
pub mod audit;
pub mod builtin;
pub mod loader;
pub mod parser;
pub mod skill_script;
pub mod store;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing::{info, warn};

use crate::agent::tool::ToolRegistry;
use crate::shared::schema::skill::SkillMeta;

pub use parser::ParsedSkill;

/// 激活结果（activate_skill 工具的返回值载荷）
#[derive(Debug, Clone)]
pub struct SkillActivation {
    /// 技能名
    pub name: String,
    /// 指令正文（剥 frontmatter，结构化包装后返回）
    pub body: String,
    /// 捆绑资源相对路径清单（不预读内容）
    pub resources: Vec<String>,
    /// 本次是否首次激活（false = 已在上下文中，返回"已加载"提示）
    pub newly_activated: bool,
}

/// Skill 管理器——catalog 只读，激活状态内部可变
///
/// - catalog 启动构建后只读（按 name 排序，保证 system prompt 段落确定性）
/// - 激活状态存内部 Mutex（工具只有 ToolContext 无 Session 访问权，ADR-008 决策 D2）
/// - checkpoint 恢复后激活状态丢失可接受：技能正文每轮由 system prompt 注入，可重新激活
#[derive(Debug)]
pub struct SkillManager {
    /// catalog（启动构建后只读）
    catalog: Vec<SkillMeta>,
    /// 当前会话已激活技能名
    activated: Mutex<HashSet<String>>,
    /// 已激活技能正文缓存（name → body，激活时填充）
    bodies: Mutex<HashMap<String, String>>,
    /// 已激活技能的工具白名单（name → allowed-tools 清单；None = 未声明，按默认策略）
    ///
    /// 设计文档决策 5「allowed-tools 从严」：声明了清单的技能在激活期间
    /// 仅允许清单内工具；未声明的按默认策略（全部只读工具 + run_script）。
    policies: Mutex<HashMap<String, Option<Vec<String>>>>,
    /// 已激活技能的真实根目录（name → 解析后的技能目录；兼容 zip 外层包装目录历史数据）
    roots: Mutex<HashMap<String, PathBuf>>,
}

impl SkillManager {
    /// 从技能元数据构建（catalog 截断到 max_catalog，只收 enabled；按 name 排序）
    ///
    /// - `max_catalog == 0` 表示不限制
    /// - 超限部分记录 warn 日志
    pub fn new(skills: Vec<SkillMeta>, max_catalog: usize) -> Self {
        let mut enabled: Vec<SkillMeta> = skills.into_iter().filter(|s| s.enabled).collect();
        enabled.sort_by(|a, b| a.name.cmp(&b.name));
        if max_catalog > 0 && enabled.len() > max_catalog {
            warn!(
                total = enabled.len(),
                max = max_catalog,
                "技能数量超过 catalog 上限，超限部分不会注入 system prompt"
            );
            enabled.truncate(max_catalog);
        }
        Self {
            catalog: enabled,
            activated: Mutex::new(HashSet::new()),
            bodies: Mutex::new(HashMap::new()),
            policies: Mutex::new(HashMap::new()),
            roots: Mutex::new(HashMap::new()),
        }
    }

    /// 可用技能名列表（catalog 顺序，供 activate_skill 工具 schema enum）
    pub fn names(&self) -> Vec<String> {
        self.catalog.iter().map(|m| m.name.clone()).collect()
    }

    /// 按名查询元数据
    pub fn get_meta(&self, name: &str) -> Option<&SkillMeta> {
        self.catalog.iter().find(|m| m.name == name)
    }

    /// catalog 是否为空（空则不注册 activate_skill 工具，决策 D7）
    pub fn is_empty(&self) -> bool {
        self.catalog.is_empty()
    }

    /// 激活技能：返回结构化内容（含资源清单）；已激活则 `newly_activated = false`
    ///
    /// - 名称不在 catalog / 未启用 → Err（工具层转为 ToolResult::error）
    /// - 读 body 失败（文件缺失）→ Err
    pub fn activate(&self, name: &str) -> anyhow::Result<SkillActivation> {
        let meta = self
            .get_meta(name)
            .ok_or_else(|| anyhow::anyhow!("未知技能：{name}（不在 catalog 中）"))?;

        // 已激活：去重，返回"已加载"提示（不重复注入全文）
        let already = self
            .activated
            .lock()
            .map(|s| s.contains(name))
            .unwrap_or(false);
        if already {
            return Ok(SkillActivation {
                name: name.to_string(),
                body: String::new(),
                resources: Vec::new(),
                newly_activated: false,
            });
        }

        // 首次激活：定位真实技能根（兼容 zip 外层包装目录未剥离的历史数据），
        // 再读取正文 + 枚举资源
        let root = resolve_skill_root(Path::new(&meta.base_dir));
        if root != Path::new(&meta.base_dir) {
            warn!(
                skill = %name,
                base_dir = %meta.base_dir,
                root = %root.display(),
                "技能 SKILL.md 位于嵌套目录，已按真实根目录解析（兼容历史导入数据）"
            );
        }
        let location = root.join("SKILL.md");
        let body = std::fs::read_to_string(&location)
            .map_err(|e| anyhow::anyhow!("读取技能正文失败（{}）：{e}", location.display()))?;
        let parsed = parser::parse_skill_md(&root, &body, meta.source, meta.trust)?
            .ok_or_else(|| anyhow::anyhow!("技能正文解析失败：{name}"))?;

        // allowed-tools 策略（设计文档决策 5：声明清单则从严，未声明按默认策略）
        let allowed_tools = parser::parse_frontmatter(&body)
            .and_then(|raw| raw.allowed_tools)
            .map(|list| {
                list.split_whitespace()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
            });

        let resources = list_resources(&root);
        if let (Ok(mut activated), Ok(mut bodies), Ok(mut policies), Ok(mut roots)) = (
            self.activated.lock(),
            self.bodies.lock(),
            self.policies.lock(),
            self.roots.lock(),
        ) {
            activated.insert(name.to_string());
            bodies.insert(name.to_string(), parsed.body.clone());
            policies.insert(name.to_string(), allowed_tools);
            roots.insert(name.to_string(), root.clone());
        }
        info!(skill = %name, "技能已激活");

        Ok(SkillActivation {
            name: name.to_string(),
            body: parsed.body,
            resources,
            newly_activated: true,
        })
    }

    /// system prompt 的 catalog 段（静态，含行为指令 + 技能清单）
    ///
    /// catalog 为空返回空串（调用方不生成段落，行为与无技能一致）。
    pub fn catalog_section(&self) -> String {
        if self.catalog.is_empty() {
            return String::new();
        }
        let mut parts = vec![
            "## 可用技能".to_string(),
            "以下技能提供特定任务的专门指令。当任务匹配某技能描述时，先调用 activate_skill 加载其完整指令，再按其指令执行；需要运行技能自带脚本（scripts/ 目录下的 .py/.sh/.swift）时用 run_skill_script，script 参数必须是该技能 scripts/ 下已存在的文件名，不要自行新写脚本替代。".to_string(),
        ];
        for meta in &self.catalog {
            parts.push(format!("- `{}`：{}", meta.name, meta.description));
        }
        parts.join("\n")
    }

    /// system prompt 的已激活技能正文段（每轮刷新，含去重）
    ///
    /// 无已激活技能返回空串。正文按激活顺序拼接（catalog 顺序），
    /// 技能文件读取路径提示：绑定技能位于 workspace 内 `.agents/skills/{name}/`（workspace 相对），
    /// 未绑定技能目录在全局 skills_dir（read_file 不可达，见 build_skills 边界）。
    pub fn activated_section(&self) -> String {
        let (activated, bodies, roots) = (
            self.activated.lock().unwrap_or_else(|e| e.into_inner()),
            self.bodies.lock().unwrap_or_else(|e| e.into_inner()),
            self.roots.lock().unwrap_or_else(|e| e.into_inner()),
        );
        if activated.is_empty() {
            return String::new();
        }
        let mut parts: Vec<String> = Vec::new();
        for meta in &self.catalog {
            if !activated.contains(&meta.name) {
                continue;
            }
            let body = bodies.get(&meta.name).cloned().unwrap_or_default();
            if body.is_empty() {
                continue;
            }
            let root = roots
                .get(&meta.name)
                .cloned()
                .unwrap_or_else(|| PathBuf::from(&meta.base_dir));
            parts.push(format!(
                "<skill_content name=\"{}\">\n{}\n技能目录：{}\n技能内文件读取用 read_file/ls_dir：path 填 .agents/skills/{}/<资源相对路径>（如 .agents/skills/{}/references/xxx.md），或用技能目录绝对路径拼接；\n运行技能 scripts/ 下的脚本用 run_skill_script（script 填文件名）。\n</skill_content>",
                meta.name, body, root.display(), meta.name, meta.name
            ));
        }
        if parts.is_empty() {
            return String::new();
        }
        let mut out = vec!["## 已激活技能（必须遵守其指令）".to_string()];
        out.extend(parts);
        out.join("\n\n")
    }

    /// 注册激活工具到 registry（catalog 为空时不注册，决策 D7）
    ///
    /// 调用方：agent 装配处（run_loop / repl / build_registry）。
    pub fn register_activator(self: &Arc<Self>, registry: &mut ToolRegistry) {
        if self.is_empty() {
            return;
        }
        registry.register(Arc::new(activator::ActivateSkillTool::new(self.clone())));
    }

    /// 注册 run_skill_script 工具（plan 26，ADR-035）；catalog 空则不注册（D7 约定）
    ///
    /// `SkillScriptTool` 与 `SkillManager` 同处 `external/skill`，注册与 `call` 的
    /// `ctx.skills` 取数都在扩展层内完成，`tool/` 层不反向依赖 skill，无双向环。
    pub fn register_skill_script(self: &Arc<Self>, registry: &mut ToolRegistry) {
        if self.is_empty() {
            return;
        }
        registry.register(Arc::new(skill_script::SkillScriptTool::new(&self.clone())));
    }

    /// 技能元数据只读视图（诊断 / CLI 展示用）
    pub fn metas(&self) -> &[SkillMeta] {
        &self.catalog
    }

    /// 技能当前生效的真实根目录（激活时缓存；未激活则按需解析一次）。
    ///
    /// 供 activate_skill 输出与 run_skill_script 脚本定位共用，保证两层工具看到同一目录。
    pub(crate) fn root_dir(&self, name: &str) -> PathBuf {
        if let Ok(roots) = self.roots.lock() {
            if let Some(r) = roots.get(name) {
                return r.clone();
            }
        }
        self.get_meta(name)
            .map(|m| resolve_skill_root(Path::new(&m.base_dir)))
            .unwrap_or_default()
    }

    /// 校验工具调用是否被已激活技能允许（allowed-tools 从严，设计文档决策 5）
    ///
    /// 规则：
    /// - 无已激活技能 → 放行（无技能上下文，行为与现状一致）
    /// - `activate_skill` 与控制工具（`finish` / `ask_user`）→ 放行（激活机制与循环控制不受限）
    /// - 每个已激活技能按各自策略校验，**全部**通过才放行（任一技能禁止即拦截）：
    ///   - 声明了 `allowed-tools` → 仅允许清单内工具
    ///   - 未声明 → 默认策略：全部只读工具 + `run_script` + `run_skill_script`（ADR-035）
    ///
    /// `is_read_only` 由调用方从 Tool trait 查询（默认策略依赖只读判定）。
    pub fn check_tool_allowed(&self, tool_name: &str, is_read_only: bool) -> Result<(), String> {
        let activated = self.activated.lock().unwrap_or_else(|e| e.into_inner());
        if activated.is_empty() {
            return Ok(());
        }
        if tool_name == "activate_skill" || matches!(tool_name, "finish" | "ask_user") {
            return Ok(());
        }
        let policies = self.policies.lock().unwrap_or_else(|e| e.into_inner());
        for meta in &self.catalog {
            if !activated.contains(&meta.name) {
                continue;
            }
            let allowed = match policies.get(&meta.name) {
                Some(Some(list)) => list.iter().any(|t| t == tool_name),
                // 未声明 → 默认策略：全部只读工具 + run_script + run_skill_script
                _ => is_read_only || tool_name == "run_script" || tool_name == "run_skill_script",
            };
            if !allowed {
                return Err(format!(
                    "技能 {} 的 allowed-tools 白名单禁止调用工具 {tool_name}（激活期间仅可用已声明工具）",
                    meta.name
                ));
            }
        }
        Ok(())
    }
}

/// 用户显式激活解析（ADR-008 决策 3 辅路径）：输入以 `/技能名` 开头时直接激活，不进 LLM 决策
///
/// - 输入不以 `/` 开头、或 `/` 后首词不是 catalog 内技能名 → None（走正常路径）
/// - 命中 → `Some((技能名, 剩余文本))`；剩余为空时以技能名作为用户消息
pub fn user_activation(manager: &SkillManager, input: &str) -> Option<(String, String)> {
    let rest = input.trim().strip_prefix('/')?;
    if rest.is_empty() {
        return None;
    }
    let (name, rest) = match rest.find(char::is_whitespace) {
        Some(i) => (&rest[..i], rest[i..].trim()),
        None => (rest, ""),
    };
    if manager.get_meta(name).is_none() {
        return None;
    }
    let rest = if rest.is_empty() { name.to_string() } else { rest.to_string() };
    Some((name.to_string(), rest))
}

/// 便捷构造：确保内置种子落盘 → 汇总技能元数据（目录 + DB）→ 构建 SkillManager
///
/// - `skills_root`：技能根目录（平铺，不分子目录）
/// - `db` 为 None 时仅目录扫描（纯内存模式）；Some 时合并租户技能（含平台级 tenant 0）
pub async fn build_manager(
    db: Option<&sea_orm::DatabaseConnection>,
    tenant_id: i64,
    skills_root: &Path,
    max_catalog: usize,
) -> anyhow::Result<Arc<SkillManager>> {
    builtin::ensure_builtin_skills(skills_root).await?;
    let metas = store::load_all_skills(db, tenant_id, skills_root).await?;
    Ok(Arc::new(SkillManager::new(metas, max_catalog)))
}

/// 审计载荷补强：低信任技能激活时在调用参数追加 `trust` 标记（plan 08 步骤 8 设计要点 5）
///
/// 只增强审计记录（ToolExecRecord.args），不改工具行为；报表可区分来源信任级。
/// 非 activate_skill 调用 / 非低信任技能 → 原样返回。
pub fn audit_marked_args(
    skills: Option<&Arc<SkillManager>>,
    name: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    if name != "activate_skill" {
        return args.clone();
    }
    let Some(manager) = skills else {
        return args.clone();
    };
    let Some(skill_name) = args.get("name").and_then(|v| v.as_str()) else {
        return args.clone();
    };
    let is_low = manager
        .get_meta(skill_name)
        .map(|m| m.trust == crate::shared::schema::skill::SkillTrustLevel::Low)
        .unwrap_or(false);
    if !is_low {
        return args.clone();
    }
    let mut out = args.clone();
    out["trust"] = serde_json::json!("low");
    out
}

/// 解析技能真实根目录（兼容 zip 外层包装目录未剥离的历史导入数据）。
///
/// - `base_dir/SKILL.md` 存在 → 直接返回 base_dir（标准平铺布局）
/// - 否则在 base_dir 一层子目录中查找首个含 SKILL.md 者（按目录名排序保证确定性）
/// - 均未命中 → 回退 base_dir（保持错误信息指向原目录，可读）
pub(crate) fn resolve_skill_root(base_dir: &Path) -> PathBuf {
    if base_dir.join("SKILL.md").is_file() {
        return base_dir.to_path_buf();
    }
    let Ok(entries) = std::fs::read_dir(base_dir) else {
        return base_dir.to_path_buf();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for d in dirs {
        if d.join("SKILL.md").is_file() {
            return d;
        }
    }
    base_dir.to_path_buf()
}

/// 枚举技能目录下的捆绑资源（相对路径，一层深，排除 SKILL.md 自身）
fn list_resources(base_dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let Ok(entries) = std::fs::read_dir(base_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let rel = path
                .strip_prefix(base_dir)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if rel != "SKILL.md" && !rel.is_empty() {
                out.push(rel);
            }
        } else if path.is_dir() {
            if let Ok(sub) = std::fs::read_dir(&path) {
                for sub_entry in sub.flatten() {
                    let sub_path = sub_entry.path();
                    if sub_path.is_file() {
                        let rel = sub_path
                            .strip_prefix(base_dir)
                            .map(|p| p.to_string_lossy().replace('\\', "/"))
                            .unwrap_or_default();
                        out.push(rel);
                    }
                }
            }
        }
    }
    out.sort();
    out
}
