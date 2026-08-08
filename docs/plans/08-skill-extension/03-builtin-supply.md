# 步骤 3：内置技能供给 + 目录扫描

> 文件：`src/agent/external/skill/builtin.rs`、`src/agent/external/skill/loader.rs`
> 依赖：[步骤 2](./02-frontmatter-parser.md)（parser）

---

## 目标

实现技能发现：内置技能种子（常量 + 幂等落盘）与技能目录扫描（`{workspace_root}/skills/` 下子目录含 `SKILL.md` 即视为技能）。

---

## 模块结构

```
src/agent/external/skill/
├── mod.rs     ← 登记 builtin / loader / parser
├── parser.rs  ← 步骤 2
├── builtin.rs ← 新增：内置技能种子
└── loader.rs  ← 新增：目录扫描
```

---

## 核心定义

```rust
//! 内置技能种子——随部署产物提供的平台通用技能。
//! 以常量形式内嵌，启动时幂等落盘到 {workspace_root}/skills/builtin/，
//! 保证纯内存模式也能使用（无需部署拷贝步骤）。

/// 内置技能清单（name + 描述 + 正文；scripts 等资源随正文用相对路径引用）
pub const BUILTIN_SKILLS: &[BuiltinSkillSeed] = &[
    BuiltinSkillSeed {
        name: "data-analysis",
        description: "对 CSV/JSON 数据做聚合统计、生成摘要。当用户要求分析数据、统计汇总时使用。",
        body: "\
# 数据分析

## 步骤
1. 用 run_script 执行 scripts/aggregate.ts 对数据聚合统计
2. 用 read_data 读取结果文件
3. 向用户输出结构化摘要

## 边界情况
- 数据量超过 10MB 时先抽样再聚合
",
        scripts: &[("scripts/aggregate.ts", "// 聚合脚本（占位）\n")],
    },
    // ... 第二个内置技能（如 doc-summary）按需补充
];

/// 内置技能种子定义
pub struct BuiltinSkillSeed {
    pub name: &'static str,
    pub description: &'static str,
    pub body: &'static str,
    /// (相对路径, 内容) 捆绑资源
    pub scripts: &'static [(&'static str, &'static str)],
}

/// 幂等落盘：内置技能目录缺失时创建并写入种子文件（已存在则跳过）
///
/// - 根目录：`{workspace_root}/skills/builtin/{name}/`
/// - 返回落盘（或已存在）的技能目录列表
pub async fn ensure_builtin_skills(root: &std::path::Path) -> anyhow::Result<Vec<std::path::PathBuf>>;

/// 扫描技能根目录下的所有技能
///
/// - 规则：`root` 下每个含 `SKILL.md` 的子目录 = 一个技能（深度 1）
/// - 跳过 `.git` / `node_modules`；子目录数量上限 2000（防失控扫描）
/// - 解析失败 / 缺 description 的技能记日志跳过；warn 类问题照常收录
/// - 按 name 去重：同名取后扫描到的（记录 warn），保证确定性输出按 name 排序
pub async fn scan_skills(root: &std::path::Path) -> Vec<ParsedSkill>;
```

### 技能存储布局（对应设计文档 §3.1）

```
{workspace_root}/skills/            ← 运行时技能根
├── builtin/                        ← 内置（ensure_builtin_skills 幂等维护）
│   └── data-analysis/
│       ├── SKILL.md
│       └── scripts/aggregate.ts
└── tenant-{tenant_id}/             ← 租户级（阶段 2 步骤 7 支持）
```

---

## 调用关系

```
agent::run_loop（步骤 6 接线）
    │
    ├─ ensure_builtin_skills(workspace_root/skills)  → 内置种子落盘（幂等）
    │
    ▼
scan_skills(root/skills/builtin)  →  Vec<ParsedSkill>
    └─ parser::parse_skill_md（source=Builtin, trust=High）
```

---

## 设计要点

1. **内置技能"种子常量 + 幂等落盘"（决策 D8）**：纯内存模式（无 DB、无部署拷贝）也能跑通最小闭环；落盘后 loader 统一走目录扫描，无"内置特判路径"。
2. **扫描深度固定为 1**：`root/skills/*/SKILL.md`，不递归——与标准目录约定一致，天然防失控（官方建议深度 4-6 上限，我们取 1 更严格，因为技能目录就是一层）。
3. **信任来源注入**：内置扫描固定 `(Builtin, High)`；租户目录（步骤 7）固定 `(Tenant, Medium)`——loader 按目录来源注入，技能文件本身无权声明（延续步骤 2 设计要点 4）。
4. **`ensure_builtin_skills` 幂等**：不覆盖已存在文件（用户可能改了内置技能，覆盖会丢改动）；仅创建缺失文件。
5. **去重策略**：同名技能保留后扫描到的并 warn——与官方"project 覆盖 user"精神一致（后扫描 = 更靠近部署层）。

---

## 验收

- [ ] `cargo test skill`：`ensure_builtin_skills` 幂等（两次调用目录一致）、`scan_skills` 正确发现/跳过（含 `.git`、缺 SKILL.md、坏 frontmatter）
- [ ] `cargo run agent run`（内存模式）启动日志出现内置技能扫描结果
