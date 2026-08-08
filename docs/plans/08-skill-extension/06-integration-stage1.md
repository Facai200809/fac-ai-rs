# 步骤 6：阶段 1 集成（最小闭环接线 + 端到端验证）

> 文件：`src/agent/mod.rs`、`src/agent/repl.rs`、`src/test/unit/skill.rs`、`src/test/unit/loop_engine.rs`
> 依赖：[步骤 5](./05-activate-skill-tool.md)

---

## 目标

把 01~05 的组件接入 `run_loop` / REPL，完成阶段 1 最小闭环：纯内存模式可扫描内置技能 → catalog 注入 system prompt → 模型经 `activate_skill` 激活 → 正文进入上下文 → 捆绑脚本可执行。并以端到端用例验证。

---

## 模块结构

```
src/agent/
├── mod.rs     ← run_loop / build_persistent_engine / build_registry 接线
└── repl.rs    ← REPL 构造点同步接线

src/test/unit/
├── skill.rs        ← 新增：parser / loader / manager / activator 单元测试
└── loop_engine.rs  ← 追加：激活全链路集成用例
```

---

## 核心定义

### agent/mod.rs 接线（run_loop 内存分支）

```rust
pub async fn run_loop(cfg: &AppConfig, conversation_id: Option<i64>, user_input: &str, max_turns: usize) -> anyhow::Result<()> {
    // ... 既有结构，新增技能装配：
    // 1. 技能根：{workspace_root}/skills
    // 2. skill_enable == true 时：
    //    - ensure_builtin_skills(skills_root).await?        （步骤 3，幂等落盘）
    //    - build_manager(skills_root, cfg.agent.skill_max_catalog).await?  （步骤 4）
    //    - manager.register_activator(&mut registry)         （catalog 非空时注册）
    // 3. ContextConfig { skills: Some(manager), .. }  → LoopEngine
    // 4. skill_enable == false 或目录为空 → skills: None（catalog 空段，行为与现状一致）
}
```

装配辅助（build_registry 内部或 run_loop 内，按既有结构落位）：

```rust
/// 装配技能组件；未启用或无技能时返回 None（调用方按 Option 处理）
async fn build_skills(
    cfg: &AppConfig,
    registry: &mut ToolRegistry,
) -> anyhow::Result<Option<Arc<SkillManager>>> {
    { ... }
}
```

### repl.rs 同步接线

```rust
// ctx_config(cfg) 构造 ContextConfig 时同样注入 skills（与 run_loop 同一装配辅助）
```

### 测试：test/unit/skill.rs（新增，归口 skill 模块）

```rust
//! skill 扩展层单元测试（计划 08）

mod parser_tests { ... }    // 步骤 2 验收用例
mod loader_tests { ... }    // 步骤 3 验收用例
mod manager_tests { ... }   // 步骤 4 验收用例
mod activator_tests { ... } // 步骤 5 验收用例
```

### 测试：loop_engine.rs 追加集成用例（沿用既有 FakeProvider 模式）

```rust
/// 全链路：FakeProvider 模拟模型依次调用 activate_skill → EndTurn
///
/// 断言：
/// 1. 首轮推理请求的 system prompt 含 <available_skills> catalog 段
/// 2. activate_skill 执行后，下一轮推理请求的 system prompt 含技能正文段
/// 3. 输出 LoopOutcome::Completed
#[tokio::test]
async fn skill_activation_end_to_end() { ... }
```

---

## 调用关系

```
mas agent run "分析数据"（内存模式）
    │
    ▼
run_loop
    ├─ build_skills：ensure_builtin_skills → build_manager → register_activator
    │
    ▼
LoopEngine.run(session, input)
    ├─ 首轮 REASON：system prompt = base + catalog 段 + 工具清单（含 activate_skill）...
    ├─ 模型：tool_use(activate_skill, "data-analysis")
    ├─ DISPATCH → 正文注入 → 下一轮 REASON：system prompt + 激活段
    ├─ 模型：tool_use(run_script, "scripts/aggregate.ts") → 沙箱执行
    └─ 模型：finish → Completed
```

---

## 设计要点

1. **`skill_enable=false` 时行为与现状完全一致**：`skills=None`、无 catalog 段、不注册工具——配置开关是干净的总闸，回归风险最小化。
2. **技能装配收敛到单一辅助函数**：`run_loop`、`build_persistent_engine`、`repl` 三处构造点共用 `build_skills`，避免三份装配逻辑漂移。
3. **端到端用例用 FakeProvider 驱动**（项目既有测试模式）：不依赖真实 LLM，确定性验证"catalog → 激活 → 正文入上下文"链路；真实模型行为属人工验证（`mas agent run`）。
4. **目录扫描失败不阻断 agent 启动**：技能是增强能力，扫描/落盘失败仅 `warn!` 并继续（`skills=None`）——agent 主功能不受技能子系统故障牵连。
5. **契约同步起点**：`activate_skill` 成为新工具，纳入 spec 行为契约（agent-contract / api-contract），由 `/mas-contract` 在实现后同步（README 契约同步节）。

---

## 验收

- [ ] `cargo test` 全绿（新增 skill.rs + loop_engine 集成用例；既有 260+ 用例回归）
- [ ] `cargo run agent run "分析数据"`（内存模式）日志可见：内置技能扫描 → catalog 注入
- [ ] `cargo run agent repl` 的 `tools` 命令可见 `activate_skill`（若有内置技能）
- [ ] `skill-enable = false` 时启动日志无技能相关输出（开关回归）
