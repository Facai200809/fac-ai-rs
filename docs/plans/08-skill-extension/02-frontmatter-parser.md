# 步骤 2：SKILL.md frontmatter 解析与校验

> 文件：`src/agent/external/skill/parser.rs`（新建，含 `mod.rs` 登记）
> 依赖：[步骤 1](./01-config-and-schema.md)（SkillMeta）
> Cargo.toml 新增：`serde_yml`

---

## 目标

实现 SKILL.md 的 YAML frontmatter 解析与命名/描述校验，对齐 Agent Skills 开放标准（agentskills.io），采用宽松加载策略（warn 不阻断）。

---

## 模块结构

```
src/agent/external/
├── mod.rs        ← 新增：pub mod skill;
└── skill/
    ├── mod.rs    ← 登记 parser 子模块（SkillManager 在步骤 4 加入）
    └── parser.rs ← 新增：frontmatter 解析与校验
```

---

## 核心定义

```rust
//! SKILL.md frontmatter 解析器——对齐 agentskills.io Specification。
//! 宽松策略：结构性错误（缺 name/description、YAML 不可解析）才跳过；
//! 风格性问题（目录名不匹配、超长）仅 warn。

use anyhow::Result;
use crate::shared::schema::skill::{SkillMeta, SkillSource, SkillTrustLevel};

/// 解析后的技能原始字段（frontmatter + 正文切分）
#[derive(Debug, Clone)]
pub struct ParsedSkill {
    /// 元数据（name/description 校验后填充）
    pub meta: SkillMeta,
    /// 正文（frontmatter 之后的 markdown，剥除分隔符）
    pub body: String,
    /// 校验告警（不阻断加载）
    pub warnings: Vec<String>,
}

/// 从 SKILL.md 文件内容解析技能
///
/// - `dir`：技能根目录（父目录名须与 name 一致，不一致仅 warn）
/// - `source` / `trust`：由供给方（loader）传入，不由文件决定
pub fn parse_skill_md(
    dir: &std::path::Path,
    content: &str,
    source: SkillSource,
    trust: SkillTrustLevel,
) -> Result<Option<ParsedSkill>>;

/// 从 SKILL.md 正文解析 frontmatter（YAML 块 → 原始字段）
///
/// - 开头 `---` 与闭合 `---` 之间的 YAML 为 frontmatter
/// - 解析失败 / 缺 name / 缺 description → 返回 None（调用方跳过并记日志）
/// - malformed YAML（如 description 含裸冒号）→ 尝试引号包裹后重试（兼容他端产物）
pub fn parse_frontmatter(content: &str) -> Option<RawFrontmatter>;

/// frontmatter 原始字段（serde_yml 反序列化目标）
#[derive(Debug, Clone, serde::Deserialize)]
pub struct RawFrontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub compatibility: Option<String>,
    #[serde(default)]
    pub metadata: Option<std::collections::HashMap<String, String>>,
    #[serde(default)]
    pub allowed_tools: Option<String>,
}

/// 名称校验（对齐规范：1-64、小写字母数字+连字符、不首尾连字符、不连续连字符）
pub fn validate_name(name: &str) -> Result<(), String>;

/// 描述校验（1-1024 字符、非空）
pub fn validate_description(desc: &str) -> Result<(), String>;
```

---

## 调用关系

```
loader::scan (步骤 3)
    │  读取 {dir}/SKILL.md
    ▼
parser::parse_skill_md
    ├─ parse_frontmatter → None（不可解析/缺必需字段）→ 记 error! 跳过
    ├─ validate_name / validate_description → Err → 按严重度处理
    │     ├─ name 缺失 → 跳过（结构性）
    │     ├─ name 不匹配目录名 / 超长 → warn + 加载
    │     └─ description 缺失 → 跳过（catalog 依赖描述触发）
    └─ Ok(ParsedSkill) → 供 SkillManager / store 使用
```

---

## 设计要点

1. **宽松校验而非严格拒绝**（官方实现指南 Lenient validation）：跨客户端兼容优先——他端产出的 SKILL.md 可能 name 与目录不一致（warn 照常加载）；只有缺 description 或 YAML 完全不可解析才跳过（catalog 披露依赖描述，缺了模型无法触发）。
2. **malformed YAML 兜底**：常见病是 `description: Use this when: ...`（裸冒号破坏 YAML），先按规范解析，失败后把含冒号的值加引号重试，降低生态技能加载失败率。
3. **用 `serde_yml` 而非 `serde_yaml`**：serde_yaml 已停止维护；serde_yml 是 API 兼容的活跃 fork（或按实现时 crates.io 状态选 serde_norway，二者均可，在代码注释标明选型理由）。
4. **`source`/`trust` 由供给方注入而非文件声明**：技能文件可能伪造信任声明（安全考虑）；信任分级是平台策略，不由技能自证（与设计文档 §6 一致）。
5. **返回 `Option<ParsedSkill>` 而非 Result**：解析失败不是调用方错误，是数据质量问题——`None` + 日志即完成表达，调用方无需错误分支。

---

## 验收

- [ ] `cargo check` 通过（serde_yml 依赖可用）
- [ ] `cargo test skill` 通过：合法 frontmatter / 缺 name / 缺 description / 裸冒号兜底 / 目录名不匹配（warn）/ 超长 name（warn）各用例（`test/unit/skill.rs` 新建）
