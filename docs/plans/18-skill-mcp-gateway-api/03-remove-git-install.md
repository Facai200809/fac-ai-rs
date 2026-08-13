# 步骤 3：移除 Git URL 远程安装路径

> 文件：`src/agent/external/skill/remote.rs`、`src/agent/external/skill/mod.rs`、`src/agent/external/skill/loader.rs`、`src/agent/external/skill/store.rs`、`src/cli/skill.rs`、`src/shared/config/loader.rs`、`src/shared/config/config.example.toml`、`Cargo.toml`
> 依赖：[步骤 2](./02-skill-storage-migration.md)（load_all_skills 已简化，trust_workspace 参数在本步骤移除）

---

## 目标

移除 Git URL 远程安装能力（`remote.rs` 整体删除）及其关联的 CLI 分支、配置项、workspace 信任加载，同时保留 `install_local` 所依赖的 `copy_dir` 工具函数（迁移到 `loader.rs`）。install 命令此后只支持本地目录安装。

---

## 模块结构

```
src/agent/external/skill/
├── remote.rs                           ← ✗ 整体删除
├── mod.rs                              ← 移除 pub mod remote; / use remote;
├── loader.rs                           ← 移除 scan_workspace_dir；新增 copy_dir（从 remote.rs 迁入）
└── store.rs                            ← load_all_skills 移除 trust_workspace 参数 + scan_workspace_dir 调用

src/cli/
└── skill.rs                            ← 移除 Git URL 分支 + is_git_url + skill_name 参数 + remote import
                                         install_local 的 remote::copy_dir → loader::copy_dir

src/shared/config/
├── loader.rs                           ← 移除 skill_remote_enabled + skill_trust_workspace 字段
└── config.example.toml                 ← 移除 skill-remote-enabled + skill-trust-workspace

Cargo.toml                              ← 移除 git2 依赖
```

---

## 核心定义

### agent/external/skill/remote.rs — 整体删除

> 删除整个文件。其中包含以下函数，逐个确认引用情况：
>
> | 函数 | 外部引用 | 处理方式 |
> |------|---------|---------|
> | `install_from_git` | `cli/skill.rs` Install 分支 | 随 Git URL 分支一并移除 |
> | `install_from_repo` | 仅 remote.rs 内部 | 随文件删除 |
> | `validate_url` | 仅 remote.rs 内部 | 随文件删除 |
> | `locate_skill_dirs` | 仅 remote.rs 内部 | 随文件删除 |
> | `print_confirm_summary` | 仅 remote.rs 内部 | 随文件删除 |
> | `ask_yes_no` | 仅 remote.rs 内部 | 随文件删除 |
> | **`copy_dir`** | **`cli/skill.rs::install_local`（line 163）** | **迁移到 `loader.rs`** |
> | `temp_dir` | 仅 remote.rs 内部 | 随文件删除 |

### agent/external/skill/loader.rs — 新增 copy_dir（从 remote.rs 迁入）

```rust
/// 递归拷贝目录（覆盖语义：目标存在先清空）
///
/// 从 remote.rs 迁入——CLI 本地安装（install_local）依赖此函数。
/// 放在 loader.rs 因为它是文件系统工具，与 loader 的目录扫描职责同属文件 IO 层。
pub fn copy_dir(src: &Path, dest: &Path) -> anyhow::Result<()> { { ... } }
```

### agent/external/skill/loader.rs — 移除 scan_workspace_dir

```rust
// ── 删除 ──────────────────────────────────────────
// pub async fn scan_workspace_dir(workspace: &Path, trust_workspace: bool) -> Vec<ParsedSkill>
//
// 该函数加载 workspace 内 .agents/skills/（source=Remote, trust=Low），
// 随 Git URL 远程安装路径一并移除。
```

### agent/external/skill/mod.rs — 移除 remote 模块 + build_manager 简化

```rust
// ── 移除 ──────────────────────────────────────────
// pub mod remote;
// 以及文件顶部 use ... remote 的任何引用

// ── build_manager 签名变更 ────────────────────────

/// 便捷构造：确保内置种子落盘 → 汇总技能元数据 → 构建 SkillManager
///
/// 变更前：trust_workspace: bool 参数
/// 变更后：移除 trust_workspace（workspace 信任已废弃）
pub async fn build_manager(
    db: Option<&sea_orm::DatabaseConnection>,
    tenant_id: i64,
    skills_root: &Path,
    max_catalog: usize,
    // trust_workspace 参数移除
) -> anyhow::Result<Arc<SkillManager>> { { ... } }
```

### agent/external/skill/store.rs — load_all_skills 移除 trust_workspace

```rust
/// 汇总技能元数据：目录扫描 + DB 记录合并
///
/// 变更前签名：
///   load_all_skills(db, tenant_id, skills_root, trust_workspace: bool)
/// 变更后签名：
///   load_all_skills(db, tenant_id, skills_root)
///
/// 移除内容：
/// - trust_workspace 参数
/// - scan_workspace_dir 调用
/// - skills_root.parent() → workspace 路径推断逻辑
pub async fn load_all_skills(
    db: Option<&DatabaseConnection>,
    tenant_id: i64,
    skills_root: &std::path::Path,
    // trust_workspace 参数移除
) -> anyhow::Result<Vec<SkillMeta>> { { ... } }
```

### cli/skill.rs — 移除 Git URL 分支 + 简化 Install

```rust
// ── 移除 import ──────────────────────────────────
// use crate::agent::external::skill::remote;

// ── Install 子命令简化 ───────────────────────────

#[derive(Subcommand, Debug)]
pub enum SkillSubCommand {
    // ...
    Install {
        /// 技能来源路径（仅本地目录）
        source: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
        #[arg(long)]
        yes: bool,
        // ── 移除 skill_name 字段 ──
        // #[arg(long)]
        // skill_name: Option<String>,
    },
    // ...
}

// ── run_inner 中 Install 分支简化 ────────────────

SkillSubCommand::Install {
    source,
    tenant_id,
    yes,
    // skill_name 移除
} => {
    let db = connect(cfg).await?;
    // ── 移除 Git URL 分支 ──
    // if is_git_url(&source) { ... remote::install_from_git(...) ... }
    // ── 直接走本地安装 ──
    install_local(cfg, &db, &source, tenant_id, yes).await?;
    Ok(())
}

// ── 移除 is_git_url 函数 ─────────────────────────
// fn is_git_url(source: &str) -> bool { ... }

// ── install_local 中 copy_dir 调用更新 ───────────

async fn install_local(/* ... */) -> anyhow::Result<()> {
    // ...
    // 变更前：remote::copy_dir(&skill_dir, &dest)?;
    // 变更后：
    loader::copy_dir(&skill_dir, &dest)?;
    // ...
}
```

### shared/config/loader.rs — 移除两个字段

```rust
pub struct AgentConfig {
    // ... 既有字段

    // ── 移除 ──────────────────────────────────────
    // #[serde(rename = "skill-remote-enabled", default)]
    // pub skill_remote_enabled: bool,

    // ── 移除 ──────────────────────────────────────
    // #[serde(rename = "skill-trust-workspace", default)]
    // pub skill_trust_workspace: bool,
}
```

### shared/config/config.example.toml — 移除两行

```toml
[agent]
# ── 移除 ──
# skill-remote-enabled = false
# skill-trust-workspace = false
```

### Cargo.toml — 移除 git2 依赖

```toml
# ── 移除 ──
# git2 = "0.21.0"
```

---

## 调用关系

```
                        变更前（Git URL 安装路径）

mas skill install <git-url>
    │
    ├─ is_git_url() → true
    ├─ skill_remote_enabled == false → 拒绝
    └─ remote::install_from_git()
         ├─ git2::Repository::clone
         ├─ locate_skill_dirs
         ├─ audit_skill / check_installable
         ├─ copy_dir → skills_root/tenant-{id}/{name}/
         └─ upsert_skill（source=Remote, trust=Low）

                        变更后（仅本地安装）

mas skill install <local-dir>
    │
    └─ install_local()
         ├─ locate_local_skills
         ├─ audit_skill / check_installable
         ├─ loader::copy_dir → skills_root/{name}/
         └─ upsert_skill（source=Tenant, trust=Medium）

  ────────────────────────────────────────────────────

                    copy_dir 迁移路径

变更前  remote::copy_dir(src, dest)
变更后  loader::copy_dir(src, dest)
         ↑
         cli/skill.rs::install_local 调用

  ────────────────────────────────────────────────────

                workspace 信任移除

变更前  load_all_skills(db, tenant_id, skills_root, trust_workspace)
         └─ scan_workspace_dir(workspace, trust_workspace)

变更后  load_all_skills(db, tenant_id, skills_root)
         └─ scan_all_skills(skills_root)   ← 步骤 2 已简化
```

---

## 设计要点

1. **`copy_dir` 迁移到 `loader.rs` 而非删除的原因**：`cli/skill.rs::install_local`（line 163）调用 `remote::copy_dir` 拷贝技能文件到目标目录。删除 `remote.rs` 会导致编译失败。迁移到 `loader.rs` 因为它是纯文件系统操作（递归拷贝目录），与 loader 的目录扫描职责同属文件 IO 工具层，不依赖任何 agent/remote 专属逻辑。

2. **`locate_skill_dirs` 随 remote.rs 一并删除的原因**：`locate_skill_dirs` 定位 Git 仓库中的技能目录（根含 SKILL.md 或 `skills/{name}/` 结构），仅被 `install_from_repo` 调用。`cli/skill.rs` 有独立的 `locate_local_skills` 函数处理本地目录结构，不依赖 `locate_skill_dirs`。grep 确认无其他文件引用。

3. **`git2` 依赖可安全移除**：grep `git2` 确认仅 `remote.rs` 使用（Cargo.lock 为自动生成，`docs/plans/08` 为文档）。删除 `remote.rs` 后 `git2` 成为死依赖，移除可减小编译时间和二进制体积（git2 依赖 libgit2 + openssl 系统库）。

4. **`skill_trust_workspace` 一并移除的原因**：该配置项在 plan 08 步骤 9 与远程安装同时引入，控制是否加载 workspace 内 `.agents/skills/`（source=Remote, trust=Low）。移除远程安装后，workspace 信任加载路径（`scan_workspace_dir`）不再有调用方，配置项成为死代码。移除它和 `skill_remote_enabled` 保持配置项与功能一致。

5. **`SkillSource::Remote` 枚举保留的原因**：已有 DB 记录可能包含 `source = 'remote'`（此前安装的远程技能）。移除枚举变体会导致 `parse_source` 解析失败（回退为 Tenant）。保留枚举保证向后兼容——存量远程技能记录仍可正确读取，只是不再有新增远程技能的路径。

6. **install 命令只保留本地目录安装**：移除 `is_git_url` 判断后，Install 子命令的 `source` 参数一律走 `install_local`。输入非有效目录时 `install_local` 已有 `anyhow::bail!("安装源不是有效目录")` 错误处理，行为安全。`--skill-name` 参数仅 Git URL 安装用于消歧（技能集合仓库多选一），本地安装无此场景，一并移除。
