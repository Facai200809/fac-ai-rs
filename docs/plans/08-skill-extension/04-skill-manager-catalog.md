# 步骤 4：SkillManager + system prompt 注入

> 文件：`src/agent/external/skill/mod.rs`、`src/agent/context/builder.rs`、`src/agent/context/mod.rs`、`src/agent/tool/trait.rs`、`src/agent/loop_engine.rs`
> 依赖：[步骤 3](./03-builtin-supply.md)

---

## 目标

实现 `SkillManager`（catalog 持有 + 激活状态 + 技能正文段生成），并接入上下文组装：catalog 段注入 system prompt、已激活技能正文段每轮刷新（决策 D4）。

---

## 模块结构

```
src/agent/external/skill/
├── mod.rs       ← SkillManager（catalog + 激活状态 + 对外入口）
├── parser.rs
├── builtin.rs
└── loader.rs

src/agent/
├── context/mod.rs   ← ContextConfig 增加 skills 字段
├── context/builder.rs ← ContextBuilder 增加 catalog 段与激活段组装
├── tool/trait.rs    ← ToolContext 增加 skills 字段（Option）
└── loop_engine.rs   ← 持有 SkillManager；dispatch 前注入 ToolContext
```

---

## 核心定义

### agent/external/skill/mod.rs

```rust
//! Skill 扩展层对外入口——SkillManager。
//!
//! 职责：
//! 1. 持有技能 catalog（Vec<SkillMeta>，启动构建，只读）
//! 2. 持有激活状态（Mutex<HashSet<String>>，会话内已激活技能名）
//! 3. 生成 system prompt 段落（catalog 段 + 已激活技能正文段）
//! 4. 激活：校验名称 → 读正文 → 结构化包装（供 activate_skill 工具返回）

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::shared::schema::skill::SkillMeta;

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
pub struct SkillManager {
    /// catalog（启动构建后只读，按 name 排序保证确定性）
    catalog: Vec<SkillMeta>,
    /// catalog 上限（skill-max-catalog，超限截断 + warn）
    max_catalog: usize,
    /// 当前会话已激活技能名
    activated: Mutex<HashSet<String>>,
    /// 已激活技能正文缓存（name → body，激活时填充）
    bodies: Mutex<std::collections::HashMap<String, String>>,
}

impl SkillManager {
    /// 从解析结果构建（catalog 截断到 max_catalog，只收 enabled）
    pub fn new(skills: Vec<SkillMeta>, max_catalog: usize) -> Self;

    /// 可用技能名列表（catalog 顺序，供 activate_skill 工具 schema enum）
    pub fn names(&self) -> Vec<String>;

    /// 按名查询元数据
    pub fn get_meta(&self, name: &str) -> Option<&SkillMeta>;

    /// catalog 是否为空（空则不注册 activate_skill 工具，决策 D7）
    pub fn is_empty(&self) -> bool;

    /// 激活技能：返回结构化内容（含资源清单）；已激活则返回 newly_activated=false
    ///
    /// - 名称不在 catalog / 被禁用 → Err（工具层转为 ToolResult::error）
    /// - 读 body 失败（文件缺失）→ Err
    pub fn activate(&self, name: &str) -> anyhow::Result<SkillActivation>;

    /// system prompt 的 catalog 段（静态，含行为指令 + 技能清单）
    pub fn catalog_section(&self) -> String;

    /// system prompt 的已激活技能正文段（每轮刷新，含去重）
    pub fn activated_section(&self) -> String;
}

/// 便捷构造：扫描 + 构建 SkillManager（供 agent::run_loop 接线）
pub async fn build_manager(
    skills_root: &Path,
    max_catalog: usize,
) -> anyhow::Result<Arc<SkillManager>>;
```

### context/builder.rs 改造

```rust
pub struct ContextBuilder {
    base_prompt: String,
    max_context_window: usize,
    /// skill catalog 段（构建时由 SkillManager 生成，静态）
    skill_catalog: String,
}

impl ContextBuilder {
    /// 新增参数：skill_catalog（无技能时传空串，不生成段落）
    pub fn new(base_prompt: String, max_context_window: usize, skill_catalog: String) -> Self;

    /// 新增参数：skill_section（已激活技能正文段，LoopEngine 每轮从 SkillManager 取）
    pub fn apply(
        &self,
        session: &Session,
        req: &mut InferenceRequest,
        memory: &MemoryInjection,
        skill_section: &str,
    );

    // build_system_prompt 段落顺序：base → skill_catalog → 工具清单 → 冷记忆 → 温记忆 → skill_section → 任务锚点
}
```

### context/mod.rs（ContextConfig）

```rust
pub struct ContextConfig {
    pub base_prompt: String,
    pub max_context_window: usize,
    pub max_warm_records: usize,
    pub tool_output_max_bytes: usize,
    /// skill 管理器（None = 未启用技能，决策 D5）
    pub skills: Option<std::sync::Arc<crate::agent::external::skill::SkillManager>>,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self { /* 既有默认值 */, skills: None }
    }
}
```

### tool/trait.rs（ToolContext）

```rust
pub struct ToolContext {
    // ... 既有字段
    /// skill 管理器引用（activate_skill 工具使用；LoopEngine dispatch 前补充，默认 None）
    pub skills: Option<std::sync::Arc<crate::agent::external::skill::SkillManager>>,
}
```

### loop_engine.rs

```rust
pub struct LoopEngine {
    // ... 既有字段
    /// skill 管理器（None = 未启用技能）
    skills: Option<Arc<crate::agent::external::skill::SkillManager>>,
}

impl LoopEngine {
    /// 内部从 ctx_cfg.skills 取用（new 签名不变，决策 D5）
    // 构造时：self.skills = ctx_cfg.skills.clone()

    // run_inner 的 REASON 相位改造（每轮）：
    //   let skill_section = self.skills.as_ref().map(|s| s.activated_section()).unwrap_or_default();
    //   self.context_builder.apply(session, &mut req, &injection, &skill_section);

    // dispatch_tools 前（调用处）：
    //   let mut ctx = session.tool_context();
    //   ctx.skills = self.skills.clone();
}
```

---

## 调用关系

```
run_loop（步骤 6 接线）
    │  build_manager() → Arc<SkillManager>
    ▼
ContextConfig { skills: Some(manager), ... }
    │
    ▼
LoopEngine（每轮 REASON 相位）
    ├─ context_builder.apply(..., &manager.activated_section())  → system prompt 含 catalog + 激活段
    └─ dispatch_tools：ctx.skills = manager（注入 activate_skill 工具）
```

---

## 设计要点

1. **激活状态存 SkillManager 而非 Session（决策 D2）**：工具只有 `ToolContext` 无 Session 访问权；`Mutex<HashSet>` 承担会话内去重。checkpoint 恢复后激活状态丢失可接受——技能正文每轮由 system prompt 注入，恢复后模型可重新激活。
2. **已激活正文走 system prompt 而非 tool_result（决策 D4）**：正文是"持久行为指导"，注入历史会被滑动窗口裁剪（max_context_window 20 坐标）静默丢失；拼入 system prompt 天然免疫裁剪、跨 batch 保持，且去重是集合天然属性。代价是每轮固定 token 开销（<5000 tokens 每技能，官方推荐上限内）。
3. **`ContextConfig.skills: Option`（决策 D5）**：`LoopEngine::new` 签名不变；既有测试构造 `ContextConfig` 仅 2 处显式全字段，其余走 Default 零改动。
4. **`ToolContext.skills: Option`（决策 D3）**：`Session::tool_context()` 默认 None，既有 Session 测试零改动；LoopEngine dispatch 前统一补充，保证 activate_skill 工具一定拿得到。
5. **段落顺序**：catalog 放 base 之后、工具清单之前——模型先知道"有什么技能"，再看"有什么工具"，触发决策在工具枚举之前；激活段放记忆之后、任务锚点之前——激活的详细指令接近推理末端，降低被中间内容淹没的概率。
6. **catalog 段含行为指令**（官方实现指南）：不只是列表，还须告诉模型"任务匹配描述时调用 activate_skill 加载全文"。

---

## 验收

- [ ] `cargo test context` 通过（新增段落组装用例：无技能空段、catalog 段、激活段拼接顺序）
- [ ] `cargo test loop_engine` 通过（既有 30+ 用例不受签名影响）
- [ ] `cargo test skill`：SkillManager 去重（二次激活 newly_activated=false）、catalog 截断、禁用过滤
