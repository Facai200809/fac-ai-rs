# 步骤 9：远程 Git URL 安装 + workspace 显式信任

> 文件：`src/agent/external/skill/remote.rs`、`src/agent/external/skill/loader.rs`、`src/shared/config/loader.rs`、`src/cli/skill.rs`
> 依赖：[步骤 7](./07-db-store.md)、[步骤 8](./08-cli-management.md)
> Cargo.toml 新增：`git2`

---

## 目标

实现生态接入：`mas skill install <git-url>` 从远程仓库拉取技能（受 `skill-remote-enabled` 门禁），以及 workspace 内 `.agents/skills/` 的显式信任加载（安全默认关）。

---

## 模块结构

```
src/agent/external/skill/
├── remote.rs   ← 新增：Git 拉取 + 远程技能安装
├── loader.rs   ← 扩展：workspace 信任目录扫描
└── ...

src/shared/config/
├── loader.rs           ← AgentConfig 新增 skill-trust-workspace（默认 false）
└── config.example.toml ← 同步

src/cli/skill.rs        ← install 的 Git URL 分支（替换步骤 8 的占位错误）
```

---

## 核心定义

### shared/config/loader.rs

```rust
pub struct AgentConfig {
    // ... 既有字段
    /// 是否信任 workspace 内 .agents/skills/ 目录（安全默认关）
    #[serde(rename = "skill-trust-workspace", default)]
    pub skill_trust_workspace: bool,
}
```

### agent/external/skill/remote.rs

```rust
//! 远程技能安装——Git URL → 本地沙箱目录 + DB 元数据。
//! 受 skill-remote-enabled 门禁（安全默认关）。

use git2::Repository;

/// 从 Git URL 安装技能
///
/// - 远程仓库结构约定：`skills/{name}/SKILL.md`（或仓库根为单个技能目录）
/// - 克隆到临时目录 → 定位技能目录 → audit_skill 静态审计（复用步骤 8）
/// - 危险项 → 拒绝安装；低信任 → 交互确认（--yes 可跳过，审计留痕）
/// - 拷贝到 {skills_root}/tenant-{tenant_id}/ → upsert_skill（source=Remote, trust=Low）
/// - 完成后删除临时克隆
pub async fn install_from_git(
    db: &DatabaseConnection,
    tenant_id: i64,
    skills_root: &std::path::Path,
    url: &str,
    skill_name: Option<&str>,
    yes: bool,
) -> anyhow::Result<SkillMeta>;

/// 解析远程仓库中的技能目录
///
/// - 根目录含 SKILL.md → 单技能仓库
/// - skills/{name}/SKILL.md → 技能集合仓库（skill_name 指定或交互选择）
pub fn locate_skill_dir(repo: &Repository, skill_name: Option<&str>) -> anyhow::Result<Vec<std::path::PathBuf>> { { ... } }
```

### loader.rs 扩展（workspace 显式信任）

```rust
/// 扫描 workspace 内 .agents/skills/（source=Remote, trust=Low）
///
/// - 仅当 cfg.agent.skill_trust_workspace == true 时启用（安全默认关）
/// - 路径：{workspace_root}/conv-{conversation_id}/.agents/skills/（随项目代码带入）
/// - 加载时打审计日志（trust=low 标记）
pub async fn scan_workspace_dir(workspace: &std::path::Path, trust_workspace: bool) -> Vec<ParsedSkill> { { ... } }
```

### cli/skill.rs install 分支（替换占位）

```rust
Install { source, tenant_id, yes } => {
    // source 以 http(s):// 或 git@ 开头 → Git URL 分支
    //   - !cfg.agent.skill_remote_enabled → 报错退出（提示开启配置）
    //   - install_from_git(...)
    // 否则 → 本地目录分支（步骤 8 既有逻辑）
}
```

---

## 调用关系

```
mas skill install https://github.com/xxx/skills --tenant-id 1
    │  skill_remote_enabled == false → 拒绝（提示配置开关）
    ▼
install_from_git
    ├─ git2::Repository::clone → 临时目录
    ├─ locate_skill_dir → 定位技能
    ├─ audit_skill → 危险项拒绝 / 确认
    ├─ 拷贝 → {skills_root}/tenant-{id}/{name}/
    └─ upsert_skill（source=Remote, trust=Low）
```

```
agent run（skill_trust_workspace = true 时）
    └─ load_all_skills 追加 scan_workspace_dir（trust=low，审计留痕）
```

---

## 设计要点

1. **`git2` 而非 shell 调 git**：纯库实现，不依赖运行时环境有 git 命令；错误（网络/认证/仓库结构）结构化返回。理由记录在 Cargo.toml 注释（coding-rule §8 要求给自选轮子/新依赖说明依据——这里是成熟 crate，属正常引入）。
2. **远程仓库结构兼容两种约定**：单技能仓库（根含 SKILL.md）与技能集合仓库（`skills/{name}/`，ZeroClaw/vercel-labs 等生态标准）都支持——`skill_name` 参数消歧。
3. **`skill-remote-enabled` 是硬门禁**：默认 false（安全默认），CLI 明确报错并提示开启路径，不做静默降级（对齐 `resume` 未实现模式的报错风格）。
4. **workspace 信任是显式开关**（`skill-trust-workspace`）：随项目代码带入的 `.agents/skills/` 默认不加载——对应官方"不可信仓库注入"警告与设计文档决策 2；开启后仍按 trust=low 审计。
5. **临时克隆清理**：安装完成后删除临时目录，不留垃圾；失败路径同样清理（RAII 或 finally 语义）。
6. **git 协议白名单**：仅允许 https（及显式配置的镜像域名），拒绝 file:// 等本地协议路径（防安装阶段路径穿越）。

---

## 验收

- [ ] `cargo run skill install <git-url>`：`skill-remote-enabled=false` 拒绝；开启后安装成功、DB 记录 source=Remote、audit 报告展示
- [ ] `cargo test`：`locate_skill_dir` 两种仓库结构用例；危险项拒绝用例；`skill-trust-workspace` 开关用例
- [ ] 远程安装后 `mas skill list` 可见（trust=low 标记）；agent 运行时可激活该技能
