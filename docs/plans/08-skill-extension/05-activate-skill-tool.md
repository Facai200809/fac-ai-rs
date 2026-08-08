# 步骤 5：activate_skill 工具

> 文件：`src/agent/external/skill/activator.rs`、`src/agent/external/skill/mod.rs`（登记）
> 依赖：[步骤 4](./04-skill-manager-catalog.md)

---

## 目标

实现 `activate_skill` 工具（`Tool` trait），作为模型激活技能的唯一通道：名称 enum 防幻觉、结构化包装返回正文与资源清单、会话内去重（决策 D6）。

---

## 模块结构

```
src/agent/external/skill/
├── mod.rs       ← 登记 activator；SkillManager::register_activator 辅助
├── activator.rs ← 新增：ActivateSkillTool
└── ...
```

---

## 核心定义

```rust
//! activate_skill 工具——模型驱动激活技能（渐进式披露第二级）。
//! 返回剥掉 frontmatter 的正文 + 资源清单，结构化包装便于模型区分。

use async_trait::async_trait;
use std::sync::Arc;

use crate::agent::tool::{Tool, ToolContext};
use crate::agent::external::skill::SkillManager;
use crate::shared::schema::chat::ToolResult;

/// 技能激活工具
///
/// - `name` 参数 schema 用 enum 枚举全部技能名（防幻觉，决策 D6）
/// - read_only = true：激活是幂等只读操作，可并行调度
pub struct ActivateSkillTool {
    manager: Arc<SkillManager>,
    /// 技能名清单（构造时快照，用于 schema enum）
    names: Vec<String>,
}

impl ActivateSkillTool {
    /// 构造工具；manager 为空时不调用（决策 D7：不注册）
    pub fn new(manager: Arc<SkillManager>) -> Self;
}

#[async_trait]
impl Tool for ActivateSkillTool {
    fn name(&self) -> &str { "activate_skill" }

    fn description(&self) -> &str {
        "加载指定技能的完整指令到当前上下文。当任务匹配技能描述时调用。"
    }

    /// 参数 schema：{ "type": "object", "properties": { "name": { "type": "string", "enum": [...] } }, "required": ["name"] }
    fn schema(&self) -> serde_json::Value { { ... } }

    /// 激活是幂等只读 → 并行调度
    fn read_only(&self) -> bool { true }

    async fn call(&self, args: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        { ... }
        // 1. 解析 name 参数（缺失/非字符串 → ToolResult::error）
        // 2. ctx.skills 为 None → ToolResult::error（工具未接线，防御性）
        // 3. manager.activate(name)：
        //    - Err（未知/禁用/读失败）→ ToolResult::error
        //    - newly_activated=true → 结构化包装正文 + 资源清单返回
        //    - newly_activated=false → 返回"技能 X 已加载，直接按其指令执行"提示
    }
}
```

### 结构化包装格式（对应设计文档 §4.3）

```text
<skill_content name="data-analysis">
# 数据分析
## 步骤
...
（正文全文）

技能目录：{base_dir}
技能内相对路径均相对于技能目录。

<skill_resources>
  <file>scripts/aggregate.ts</file>
</skill_resources>
</skill_content>
```

### 注册辅助（skill/mod.rs 增加）

```rust
impl SkillManager {
    /// 注册激活工具到 registry（catalog 为空时不注册，决策 D7）
    ///
    /// 调用方：agent::build_registry（步骤 6 接线）
    pub fn register_activator(self: &Arc<Self>, registry: &mut crate::agent::tool::ToolRegistry);
}
```

---

## 调用关系

```
LLM 推理 → tool_use(activate_skill, name="data-analysis")
    ▼
dispatch_tools（ctx.skills 已注入，步骤 4）
    ▼
ActivateSkillTool::call
    ├─ manager.activate(name)
    │    ├─ 首次：读 body + 资源清单 → 结构化包装 → ToolResult::ok
    │    └─ 已激活：返回"已加载"提示（去重，不重复注入）
    └─ ToolResult 注入上下文（工具结果消息，坐标标记 batch/turn）
    ▼
下一轮推理：ContextBuilder 从 SkillManager 取 activated_section 拼入 system prompt
```

---

## 设计要点

1. **名称参数用 enum（决策 D6）**：schema 的 `enum` 把候选限制为真实存在的技能名——模型无法幻觉出不存在的技能（官方实现指南明确建议），省去"未知技能"错误分支的大部分触发。
2. **结构化包装 `<skill_content>`**：让模型明确区分"技能指令"与普通工具输出；资源清单只列路径不预读（渐进式披露第三级由模型按需 `read_data` / `run_script` 触发）。
3. **`read_only = true`**：激活不改外部状态（去重是幂等语义），与查询类工具同批并行——避免激活阻塞同一轮其他只读工具。
4. **去重返回提示而非静默成功**：已激活技能重复调用时返回明确提示（"已加载，直接执行"），模型不会重复读取全文，也不困惑为何结果"没有内容"。
5. **`ctx.skills = None` 防御分支**：工具被注册但 ctx 未注入（如测试直接调用）时返回 `ToolResult::error` 而非 panic——工具层错误不中断 loop 的既有约定。
6. **Terminal 检查**：`activate_skill` 非终止工具（`is_terminal` 默认 false）——激活后循环继续执行任务。

---

## 验收

- [ ] `cargo test skill`：schema 含 enum 且覆盖全部技能名；激活返回结构化正文；二次激活去重；未知名称报错；`ctx.skills=None` 防御
- [ ] `cargo test tool_registry`：注册/查找正常（既有用例回归）
