# 步骤 5：注册与 skill 激活策略放行

> 文件：`src/agent/tool/builtin/mod.rs`、`src/agent/external/skill/mod.rs`（`register_activator` 同款注册）+ `SkillManager::check_tool_allowed`
> 依赖：[步骤 4](./04-skill-runner.md)（工具可完整调用）

---

## 目标

把 `run_skill_script` 注册进内置工具，并确保 skill 的 `allowed-tools` 默认策略能放行它，让 skill 激活后脚本真正能无阻塞运行。

---

## 模块结构

```
src/agent/
├── tool/builtin/mod.rs            ← 注册 run_skill_script（复用 register_activator 模式）
└── external/skill/mod.rs          ← 新增 register_skill_script；check_tool_allowed 默认策略放行
```

---

## 核心定义

### 注册（仿 `register_activator`，全部在 skill 扩展层内部，不新建 tool→skill 依赖）

```rust
// external/skill/mod.rs
impl SkillManager {
    /// 注册 run_skill_script 工具；catalog 空则不注册（D7 约定）
    pub fn register_skill_script(self: &Arc<Self>, registry: &mut ToolRegistry) {
        if self.is_empty() { return; }
        registry.register(Arc::new(
            crate::agent::external::skill::skill_script::SkillScriptTool::new(self.clone())
        ));
    }
}
```

```rust
// 装配处调用（与 register_activator 并列，均在 skill 扩展层内部完成）
skill_manager.register_activator(&mut registry);   // activate_skill（既有）
skill_manager.register_skill_script(&mut registry); // run_skill_script（新增）
// run_skill_script 的 call 经 ctx.skills 取 SkillManager，无需额外接线（tool 不反向依赖 skill）
```

> 注意：因 `SkillScriptTool` 与 `SkillManager` 同处 `external/skill`，注册与 `call` 的 `ctx.skills` 取数都在扩展层内完成；`tool/` 层不需要反向依赖 `external/skill`，消除双向环。

### skill 激活默认策略放行（MUST 关联）

```rust
// skill/mod.rs check_tool_allowed —— 默认策略分支改为放行 run_skill_script
_ => is_read_only || tool_name == "run_script" || tool_name == "run_skill_script",
```

同时更新该方法 doc 注释中的默认策略描述（"全部只读工具 + run_script + run_skill_script"）。

---

## 调用关系

```
装配处(manager: Arc<SkillManager>, registry: &mut ToolRegistry)
  ├→ manager.register_activator(registry)       // activate_skill（既有）
  └→ manager.register_skill_script(registry)    // run_skill_script（新增）
LoopEngine 调用工具前：check_tool_allowed("run_skill_script", false)
  └→ 默认策略放行 → Ok
```

---

## 设计要点

1. **由 `SkillManager` 注册而非 `register_builtin_tools`**：`SkillScriptTool::new` 需要 catalog `names` 构建 schema enum（步骤 1），与 `activate_skill` 完全同构；且 catalog 空时不注册（D7 一致），避免给 LLM 一个永远报错的工具。这也复用 `register_activator` 的既有接线轨迹，不引入新装配入口。
2. **默认策略放行 `run_skill_script`**：skill 脚本执行是 `run_skill_script` 的**唯一合法目的**，未声明 `allowed-tools` 的 skill 必须能用它，否则"skill 无阻塞运行"落空（与 ADR-035 诉求冲突）。声明了 `allowed-tools` 的 skill 仍按其清单从严校验，不被本步骤放宽。
3. **仍靠 `ctx.skills` 运行时取权威 `base_dir`**：注册只快照 `names`（schema 用），运行时路径解析经 `ctx.skills.get_meta` 拿 catalog 内权威 `base_dir`，保证 LLM 无法伪造技能目录——与步骤 1 设计一致。
4. **Forbidden import 检查**：`SkillScriptTool` 与 `SkillManager` 同处 `external/skill`，注册、`call` 取 `ctx.skills`、路径解析全部在扩展层内；`skill_script.rs` 仅额外依赖 `crate::agent::tool`（Tool trait + `builtin::truncate_text`），`external/skill → tool` 单向，无 `tool → external/skill` 反向、无环，不违反 ARCHITECTURE 红线。
5. **文档/描述同步**：`run_skill_script` 加入脚本模块 `mod.rs` 的模块注释清单，保证可发现性（对齐 `run_script` 的行文）。