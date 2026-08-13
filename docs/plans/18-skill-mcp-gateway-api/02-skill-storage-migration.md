# 步骤 2：Skill 存储位置迁移——从 workspace/skills 迁移至根目录 skills/（平铺）

> 文件：`src/shared/config/loader.rs`、`src/agent/external/skill/loader.rs`、`src/agent/external/skill/builtin.rs`、`src/agent/external/skill/store.rs`、`src/agent/external/skill/mod.rs`、`src/cli/skill.rs`
> 依赖：[步骤 1](./01-shared-infra.md)（依赖 `skills_dir` 配置项）

---

## 目标

将 Skill 存储从 `{workspace}/skills/builtin|tenant-{id}/` 迁移到项目根目录 `skills/`（平铺不按来源分子目录），简化扫描逻辑——来源区分完全由 DB 的 `source` 字段决定，目录结构不再编码来源信息。

---

## 模块结构

```
src/shared/config/
└── loader.rs                          ← skills_root 来源从 workspace 改为 skills_dir

src/agent/external/skill/
├── loader.rs                          ← 简化：scan_skills + scan_tenant_dir + scan_workspace_dir
│                                        → 合并为单个 scan_all_skills
├── builtin.rs                         ← 落盘路径从 {root}/{name} 改为直接 {skills_root}/{name}
├── store.rs                           ← load_all_skills 简化（不再扫描多个子目录）
└── mod.rs                             ← build_manager 简化（不再 join("builtin")）

src/cli/skill.rs                       ← skills_root() 更新；seed_builtin 简化
```

---

## 核心定义

### 当前路径逻辑（变更前）

```
skills_root = workspace.join("skills")

扫描：
  builtin   → skills_root/builtin/{name}/SKILL.md
  tenant    → skills_root/tenant-{id}/{name}/SKILL.md
  workspace → workspace/.agents/skills/{name}/SKILL.md

落盘（builtin 种子）：
  ensure_builtin_skills(skills_root/builtin)  →  写入 skills_root/builtin/{name}/
```

### 变更后路径逻辑

```
skills_root = PathBuf::from(cfg.agent.skills_dir)   // 默认 "skills"（项目根目录）

扫描：
  所有技能 → skills_root/{name}/SKILL.md（平铺，不分子目录）

落盘（builtin 种子）：
  ensure_builtin_skills(skills_root)  →  写入 skills_root/{name}/
```

### cli/skill.rs — skills_root() 更新

```rust
/// 技能根目录（与 agent 装配一致）
fn skills_root(cfg: &AppConfig) -> PathBuf {
    // 变更前：PathBuf::from(&cfg.agent.workspace).join("skills")
    // 变更后：
    PathBuf::from(&cfg.agent.skills_dir)
}
```

### agent/external/skill/loader.rs — 简化为单个扫描函数

```rust
// ── 删除以下函数 ──────────────────────────────────
// pub async fn scan_skills(root: &Path) -> Vec<ParsedSkill>
// pub async fn scan_tenant_dir(root: &Path, tenant_id: i64) -> Vec<ParsedSkill>
// pub async fn scan_workspace_dir(workspace: &Path, trust_workspace: bool) -> Vec<ParsedSkill>

// ── 新增统一扫描函数 ──────────────────────────────

/// 扫描技能根目录下的所有技能（深度 1，平铺不分子目录）
///
/// - 扫描 skills_root 下每个含 SKILL.md 的子目录
/// - source / trust 由调用方从 DB 记录注入（目录结构不再编码来源）
/// - 跳过 .git / node_modules；子目录数量上限 2000
/// - 同名去重、按 name 排序（保留 scan_with_source 既有逻辑）
pub async fn scan_all_skills(root: &Path) -> Vec<ParsedSkill> { { ... } }

// ── 保留 scan_with_source（内部通用实现，供 scan_all_skills 复用）──
// async fn scan_with_source(root: &Path, source: SkillSource, trust: SkillTrustLevel) -> Vec<ParsedSkill>
//   → 改为不硬编码 source/trust，或由 scan_all_skills 从 DB 注入
```

> **source/trust 注入策略**：`scan_all_skills` 扫描目录返回 `ParsedSkill`，其 `meta.source` / `meta.trust` 为默认值（如 `Builtin` / `High`）。`load_all_skills` 合并 DB 记录时，DB 的 `source` / `trust_level` 字段覆盖扫描默认值——DB 是元数据唯一真相源。

### agent/external/skill/builtin.rs — 落盘路径更新

```rust
/// 幂等落盘：内置技能目录缺失时创建并写入种子文件
///
/// 变更前：root 参数为 skills_root/builtin，写入 root/{name}/
/// 变更后：root 参数为 skills_root 本身，写入 root/{name}/
pub async fn ensure_builtin_skills(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    // 内部逻辑不变：root.join(seed.name) = skills_root/{name}/
    // 变更点仅在于调用方传入的 root（不再 join("builtin")）
    { ... }
}
```

### agent/external/skill/store.rs — load_all_skills 简化

```rust
/// 汇总技能元数据：目录扫描 + DB 记录合并
///
/// 变更前：扫描 builtin + tenant-{id} + workspace 三个子目录
/// 变更后：扫描 skills_root 平铺目录（单次 scan_all_skills）
///
/// `trust_workspace` 参数在步骤 3 移除 workspace 信任后删除。
pub async fn load_all_skills(
    db: Option<&DatabaseConnection>,
    tenant_id: i64,
    skills_root: &std::path::Path,
    trust_workspace: bool,  // 步骤 3 移除
) -> anyhow::Result<Vec<SkillMeta>> {
    // 1. 平铺扫描（单一目录）
    let mut scanned = super::loader::scan_all_skills(skills_root).await;

    // 2. 内置种子登记到平台级（tenant=0）：DB 是元数据唯一真相源
    let mut db_rows: Vec<SkillMeta> = Vec::new();
    if let Some(db) = db {
        for p in &scanned {
            if p.meta.source == SkillSource::Builtin {
                upsert_skill(db, 0, &p.meta).await?;
            }
        }
        db_rows = list_skills(db, tenant_id, false).await?;
    }

    Ok(merge_skill_metas(
        scanned.into_iter().map(|p| p.meta).collect(),
        db_rows,
    ))
}
```

### agent/external/skill/mod.rs — build_manager 简化

```rust
/// 便捷构造：确保内置种子落盘 → 汇总技能元数据 → 构建 SkillManager
pub async fn build_manager(
    db: Option<&sea_orm::DatabaseConnection>,
    tenant_id: i64,
    skills_root: &Path,
    max_catalog: usize,
    trust_workspace: bool,  // 步骤 3 移除
) -> anyhow::Result<Arc<SkillManager>> {
    // 变更前：ensure_builtin_skills(&skills_root.join("builtin"))
    // 变更后：ensure_builtin_skills(skills_root)  ← 不再 join("builtin")
    builtin::ensure_builtin_skills(skills_root).await?;
    let metas = store::load_all_skills(db, tenant_id, skills_root, trust_workspace).await?;
    Ok(Arc::new(SkillManager::new(metas, max_catalog)))
}
```

### cli/skill.rs — seed_builtin 简化

```rust
/// 内置种子登记到平台级（tenant=0）：落盘 → 扫描 → upsert（幂等）
async fn seed_builtin(db: &sea_orm::DatabaseConnection, root: &PathBuf) -> anyhow::Result<()> {
    // 变更前：
    //   let builtin_root = root.join("builtin");
    //   builtin::ensure_builtin_skills(&builtin_root).await?;
    //   for p in loader::scan_skills(&builtin_root).await { ... }
    //
    // 变更后：
    builtin::ensure_builtin_skills(root).await?;
    for p in loader::scan_all_skills(root).await {
        upsert_skill(db, 0, &p.meta).await?;
    }
    Ok(())
}
```

### cli/skill.rs — install_local 目标路径更新

```rust
async fn install_local(/* ... */) -> anyhow::Result<()> {
    // ...
    // 变更前：let dest_root = skills_root(cfg).join(format!("tenant-{tenant_id}"));
    // 变更后：let dest_root = skills_root(cfg);  ← 直接平铺到 skills_root/{name}/
    let dest_root = skills_root(cfg);
    // ...
    let dest = dest_root.join(&name);  // skills_root/{name}/
    // ...
}
```

---

## 调用关系

```
                      变更前（多目录扫描）
load_all_skills
    ├─ loader::scan_skills(skills_root/builtin)         → builtin 技能
    ├─ loader::scan_tenant_dir(skills_root, tenant_id)   → tenant 技能
    └─ loader::scan_workspace_dir(workspace, trust)      → workspace 技能

                      变更后（平铺扫描）
load_all_skills
    └─ loader::scan_all_skills(skills_root)              → 全部技能（source 由 DB 决定）

  ────────────────────────────────────────────────────

                  落盘路径变化

ensure_builtin_skills：
  变更前  skills_root/builtin/{name}/SKILL.md
  变更后  skills_root/{name}/SKILL.md

install_local（CLI 本地安装）：
  变更前  skills_root/tenant-{id}/{name}/SKILL.md
  变更后  skills_root/{name}/SKILL.md

  ────────────────────────────────────────────────────

                  skills_root 来源变化

变更前  cfg.agent.workspace.join("skills")
变更后  PathBuf::from(cfg.agent.skills_dir)   // 步骤 1 新增配置项
```

---

## 设计要点

1. **平铺而非按来源分子目录的原因**：原方案用目录结构编码来源（`builtin/` vs `tenant-{id}/`），导致 scanner 需要三个函数、路径拼接逻辑分散在 store/builtin/cli 三处。迁移后来源信息完全由 DB `agent_skills.source` 字段承载，目录只管"有没有 SKILL.md"——scanner 从三个函数缩减为一个 `scan_all_skills`，路径拼接点从 5 处降为 0 处（所有调用方直接传 `skills_root`）。

2. **skills_root 从 skills_dir 而非 workspace 派生的原因**：`workspace` 是 agent 运行时的沙箱目录（每个会话有独立 workspace），而 skills 是跨会话共享的静态资源。两者语义不同，耦合在一起会导致 skills 目录随 workspace 路径变化（如 workspace 配为 `./workspace` 时 skills 在 `./workspace/skills/`，配为 `/data/ws` 时在 `/data/ws/skills/`）。独立配置项 `skills-dir`（步骤 1 新增）使路径语义明确。

3. **同名冲突在 DB 层面拒绝**：平铺后 `skills/{name}/` 的文件夹名即 skill name，同名目录会互相覆盖。防护策略：`upsert_skill` 按 `tenant_id + name + deleted_at IS NULL` 幂等——同名技能 upsert 时更新而非新增（不会产生重复行）。Gateway 上传 API（步骤 4）在落盘前额外检查 DB 是否已存在同名记录，存在则拒绝（避免覆盖他人技能）。

4. **scan_all_skills 的 source/trust 注入策略**：扫描函数无法从目录名推断来源（平铺后无来源前缀），因此 `scan_all_skills` 返回的 `ParsedSkill.meta.source` 设为默认值，`load_all_skills` 合并 DB 记录时用 DB 的 `source` / `trust_level` 字段覆盖。这维持了"DB 是元数据唯一真相源"的既有设计（plan 08 步骤 7 设计要点 1）。

5. **内置种子落盘不再 join("builtin")**：`ensure_builtin_skills(root)` 的内部逻辑是 `root.join(seed.name)`，之前调用方传 `skills_root.join("builtin")` 使落盘到 `skills_root/builtin/{name}/`，现在直接传 `skills_root` 使落盘到 `skills_root/{name}/`。函数内部零改动，仅调用方参数变更。

6. **向后兼容的数据迁移**：已有部署的技能文件位于 `{workspace}/skills/builtin/` 和 `{workspace}/skills/tenant-{id}/`。迁移后这些路径不再扫描——用户需手动将技能目录移到 `skills/`（或修改 `skills-dir` 指向旧位置）。本计划不做自动迁移脚本（技能文件数量少，手动迁移成本低；自动迁移涉及路径推断的歧义风险）。
