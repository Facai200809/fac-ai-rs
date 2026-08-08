# 步骤 8：CLI 管理命令 + 信任与审计

> 文件：`src/cli/skill.rs`、`src/cli/mod.rs`、`src/cli/agent.rs`（不动）、`src/agent/external/skill/mod.rs`（audit 辅助）
> 依赖：[步骤 6](./06-integration-stage1.md)、[步骤 7](./07-db-store.md)

---

## 目标

提供 `mas skill` 顶层命令（list / install / remove / audit），实现信任分级落地（低信任来源加载需显式确认）与激活/脚本执行的 hook 审计闭环。

---

## 模块结构

```
src/cli/
├── mod.rs    ← 登记 pub mod skill; + 顶层 SkillArgs 子命令
└── skill.rs  ← 新增：mas skill 子命令解析与分发

src/agent/external/skill/
└── mod.rs    ← SkillManager 增加 audit 辅助（技能静态检查）
```

---

## 核心定义

### cli/skill.rs

```rust
//! mas skill 管理命令（对应设计文档 §4.5）

use clap::{Parser, Subcommand};

/// 顶层 `mas skill` 参数
#[derive(Parser, Debug)]
pub struct SkillArgs {
    #[command(subcommand)]
    pub command: SkillSubCommand,
}

#[derive(Subcommand, Debug)]
pub enum SkillSubCommand {
    /// 列出可用技能（来源/信任级/启用状态）
    List,
    /// 安装技能（本地目录 / Git URL；Git 见步骤 9）
    Install {
        /// 技能来源路径（本地目录或 Git URL）
        source: String,
        /// 目标租户（默认 0 = 平台级）
        #[arg(long, default_value = "0")]
        tenant_id: i64,
        /// 跳过信任确认（低信任来源默认需要确认）
        #[arg(long)]
        yes: bool,
    },
    /// 移除技能（软删除）
    Remove {
        /// 技能名
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
    /// 审计技能：frontmatter 校验 + 脚本静态检查
    Audit {
        /// 技能名
        name: String,
        #[arg(long, default_value = "0")]
        tenant_id: i64,
    },
}

/// 入口：连接 DB（管理路径需要）→ 分发子命令
pub fn run(cfg: &AppConfig, args: SkillArgs) -> anyhow::Result<()> { { ... } }
```

### cli/mod.rs

```rust
/// 顶层子命令枚举（新增 Skill 分支）
#[derive(Subcommand, Debug)]
pub enum CliCommand {
    // ... 既有命令
    /// Skill 管理（list / install / remove / audit）
    Skill(skill::SkillArgs),
}
```

### 信任确认（install 流程）

```rust
/// 低信任来源（Remote / workspace）安装前确认：
/// - 交互模式：打印技能内容摘要（name/description/捆绑脚本清单）→ 用户 y/n
/// - 非交互（--yes）：跳过确认但审计日志记录"未经确认安装"
/// - 读取技能文件先做静态检查（复用 run_script 校验管线：路径边界/禁止 API/网络白名单）
pub async fn confirm_install(meta: &SkillMeta, dry_run: &AuditReport) -> anyhow::Result<bool> { { ... } }
```

### audit 辅助（SkillManager 或独立函数）

```rust
/// 技能审计报告
pub struct AuditReport {
    /// frontmatter 校验告警（parser warnings）
    pub warnings: Vec<String>,
    /// 捆绑脚本静态检查结果（路径边界 / 禁止 API / 网络出口 / 可疑模式）
    pub script_checks: Vec<ScriptCheck>,
    /// 是否发现可疑内容（读取指令中的外部 URL 等）
    pub suspicious: Vec<String>,
}

/// 对技能目录做静态审计（frontmatter + 脚本 + 指令外链扫描）
pub async fn audit_skill(base_dir: &std::path::Path) -> anyhow::Result<AuditReport> { { ... } }
```

### hook 审计（复用既有 HookEngine，无新代码骨架）

```
activate_skill / run_script 调用
    → PreToolUse / PostToolUse hook（既有管线）
    → ToolExecRecord 写入 agent_tool_executions（checkpoint 统一落盘）
    → 低信任技能激活时追加审计标记（args 中携带 trust=low）
```

---

## 调用关系

```
mas skill list
    → shared::db::skill_store::list_skills + loader::load_all_skills
    → 表格输出（名称/来源/信任/启用/版本）

mas skill install <source>
    → 本地目录：扫描 + audit → 确认 → 拷贝到 {skills_root}/tenant-{id}/ + upsert_skill
    → Git URL：步骤 9 支持（本步先报"未支持"错误提示步骤 9 已规划）
    → 信任确认（低信任默认询问）

mas skill remove <name>
    → delete_skill（软删除）+ 沙箱目录保留（审计追溯）

mas skill audit <name>
    → audit_skill（frontmatter + 脚本静态检查）→ 报告输出
```

---

## 设计要点

1. **`mas skill` 为顶层命令而非 `mas agent skill`**：技能管理是平台级操作（跨 conversation），与 `agent`（运行）平级；`cli/mod.rs` 顶层枚举扩展即可，不动 `agent.rs` 既有解析。
2. **信任确认是流程不是开关**：低信任来源（remote/workspace）安装前展示内容摘要并确认；`--yes` 跳过但审计留痕——对应设计文档决策 5"低信任来源的 skill 加载前需显式确认"。
3. **审计复用 run_script 静态校验管线**：不新写一套安全扫描——脚本检查项（路径边界/禁止 API/网络白名单/可疑模式）直接复用 `script_runtime` 既有实现（`docs/plans/01-master-loop` 防线 2），保证两处标准一致。
4. **审计输出不阻断安装**（除明确危险项）：audit 报告展示 + 用户判断；危险项（如脚本含 `Deno.run`）默认拒绝安装（`confirm_install` 返回 false），`--yes` 不能越过硬性危险项。
5. **hook 审计零改造**：激活与脚本执行已走既有 PreToolUse/PostToolUse + 审计表；本步只补"低信任标记"进 args 载荷，报表可区分来源信任级。
6. **软删除保留沙箱目录**：remove 只删元数据不删文件——审计追溯需要留痕；重装同名技能时 `upsert` 覆盖元数据即可复用目录。

---

## 验收

- [ ] `cargo run skill list` 输出内置技能（DB 模式）；`cargo run skill audit data-analysis` 输出报告
- [ ] `cargo test`：`confirm_install` 危险项拒绝用例、`audit_skill` 脚本检查用例（`test/unit/skill.rs`）
- [ ] 低信任安装流程：交互确认提示出现；`--yes` 跳过但审计日志含"未经确认安装"标记
