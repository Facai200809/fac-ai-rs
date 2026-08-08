# 步骤 1：配置扩展 + SkillMeta 共享类型

> 文件：`src/shared/schema/skill.rs`、`src/shared/config/loader.rs`、`src/shared/config/config.example.toml`
> 依赖：无（基础类型先行）

---

## 目标

定义 skill 的跨层共享数据结构（`SkillMeta` / 来源枚举 / 信任级枚举），并扩展配置项（激活既有 `skill-enable` 语义 + 新增远程安装开关与 catalog 上限）。

---

## 模块结构

```
src/shared/schema/
├── mod.rs        ← 登记 pub mod skill;
└── skill.rs      ← 新增：SkillMeta + SkillSource + SkillTrustLevel

src/shared/config/
├── loader.rs             ← AgentConfig 新增 2 字段
└── config.example.toml   ← 同步示例配置
```

---

## 核心定义

### shared/schema/skill.rs（纯数据，无 IO、无 agent 依赖）

```rust
//! Skill 共享类型——catalog 元数据与 DB 持久化的统一结构。
//! 对齐 Agent Skills 开放标准 frontmatter 字段（agentskills.io）。

use serde::{Deserialize, Serialize};

/// skill 来源（决定信任级与供给路径）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkillSource {
    /// 随部署产物内置（种子落盘）
    Builtin,
    /// 租户/用户上传或安装（DB 元数据 + 沙箱文件）
    Tenant,
    /// 远程 Git URL / registry 拉取
    Remote,
}

/// 信任级（低信任来源需显式确认，加载时审计）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkillTrustLevel {
    High,   // builtin
    Medium, // tenant
    Low,    // remote / workspace
}

/// skill 元数据（catalog 构建与激活的基础）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillMeta {
    /// 技能名（1-64 字符，小写字母数字+连字符，与目录名一致）
    pub name: String,
    /// 描述（1-1024 字符，触发关键词）
    pub description: String,
    /// SKILL.md 绝对路径（激活时读取正文）
    pub location: String,
    /// 技能根目录（解析相对路径引用用）
    pub base_dir: String,
    /// 来源
    pub source: SkillSource,
    /// 信任级
    pub trust: SkillTrustLevel,
    /// 是否启用（catalog 过滤）
    pub enabled: bool,
    /// 版本（metadata.version，默认 "0.0.0"）
    pub version: String,
    /// 作者（metadata.author，默认 "unknown"）
    pub author: String,
}
```

### shared/config/loader.rs（AgentConfig 扩展）

```rust
pub struct AgentConfig {
    // ... 既有字段（mcp_enable / skill_enable / a2a_enable / llm / workspace / ...）

    /// 是否允许远程安装技能（安全默认关）
    #[serde(rename = "skill-remote-enabled", default)]
    pub skill_remote_enabled: bool,

    /// catalog 注入上限（防技能目录膨胀），默认 50
    #[serde(rename = "skill-max-catalog", default = "default_skill_max_catalog")]
    pub skill_max_catalog: usize,
}

/// 默认 catalog 上限
fn default_skill_max_catalog() -> usize { 50 }
```

### config.example.toml 同步

```toml
[agent]
skill-enable = true              # 已有字段（本计划激活其语义）
skill-remote-enabled = false     # 新增：远程安装开关（安全默认关）
skill-max-catalog = 50           # 新增：catalog 上限
```

---

## 调用关系

```
AppConfig::from_file → validate → agent::run_loop
                               │
                               ├─ cfg.agent.skill_enable          → 是否加载技能
                               ├─ cfg.agent.skill_max_catalog     → catalog 截断
                               └─ cfg.agent.skill_remote_enabled  → CLI install 门禁（步骤 9）
```

---

## 设计要点

1. **`SkillMeta` 放 shared/schema 而非 agent 层**：阶段 2 的 `shared/db/skill_store.rs` 高层函数、CLI、agent 三方共用；放 agent 会让 shared 反向依赖 agent（红线）。schema 是纯数据叶子，天然适配。
2. **新增配置字段用 `#[serde(default)]`**：既有部署的 `config.toml` 不含新字段，serde default 保证向后兼容（参考 `search_api_key` 的既有模式）；`validate()` 的"数值不得为 0"规则对 `skill_max_catalog` 不适用——它是上限值而非必填开关，若走统一校验会被 0 误伤，需加入豁免名单（`EXEMPT_FIELDS`）。
3. **`SkillSource`/`SkillTrustLevel` 用枚举而非字符串**：编译期穷举，避免 DB 与运行时各写一套魔法字符串。
4. **`enabled` 字段进 `SkillMeta`**：catalog 构建时过滤禁用技能（官方实现指南：隐藏而非阻断），避免模型浪费轮次尝试加载不可用技能。
5. **`version`/`author` 默认值**：frontmatter 可选字段（标准放 `metadata` 下），解析缺省时给默认值，保证 catalog 与 DB 记录结构稳定。

---

## 验收

- [ ] `cargo check` 通过（新 schema 类型 + 配置字段编译无错）
- [ ] `cargo test config` 通过（新增字段的解析/校验用例，`test/unit/config.rs`）
- [ ] 已有 `config.toml`（无新字段）可正常解析（向后兼容用例）
