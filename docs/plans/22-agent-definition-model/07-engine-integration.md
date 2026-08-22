# 步骤 07：Engine 装配整合（conversation→agent 解析 + 绑定装配 + system_prompt）

> 文件：`src/agent/mod.rs`（build_persistent_engine / build_skills）、`src/agent/loop_engine.rs`（enable_mcp）、`src/agent/session.rs`（可选）
> 依赖：[步骤 05](./05-runtime-skill-copy.md)、[步骤 06](./06-mcp-binding-assembly.md)
> 契约：spec/agent-contract.md §12.1/§12.3/§12.4

---

## 目标

把绑定装配接进运行时主链路：按 `conversation.agent_id` 解析 AgentDef → 用 agent 的 model/budget/system_prompt 覆盖会话基线 → skill/mcp 走绑定集装配（skill 先物化进沙箱、mcp 按绑定过滤）。无 agent 绑定的存量对话维持现状。

---

## 核心定义

```rust
// src/agent/mod.rs —— 装配期新增：解析 conversation 绑定的 agent
pub async fn resolve_agent_for_conversation(
    db: &sea_orm::DatabaseConnection,
    conversation_id: i64,
) -> anyhow::Result<Option<AgentDef>> { ... }
    // 1. chat_conversations where id → agent_id（None → Ok(None)）
    // 2. agentdef::resolve_def(db, agent_id)（不可用 → warn + Ok(None) 降级现状）

// build_persistent_engine 变更点：
pub async fn build_persistent_engine(...) -> ... {
    // 1. 先读 conversation.agent_id
    let agent_def = resolve_agent_for_conversation(db, conversation_id).await?;
    // 2. system_prompt / budget / model 覆盖（若 agent_def 存在）：
    //    - session.config.max_turns / max_cost_usd 取自 agent_def（agent 绑定优先，否则用 cfg.agent 默认）
    //    - 注入 AgentDef.system_prompt 作为 custom 段（ContextConfig 传入，ContextBuilder 组装完整 system_prompt §12.4）
    // 3. skill 装配（build_skills 内分支）：
    //      agent 绑定 → materialize_skills(session.workspace, &def.skills) → build SkillManager(materialized)
    //      非绑定     → 现有 build_manager(tenant 全量)
    // 4. mcp：engine.enable_mcp(cfg, &def.mcps)   —— 传绑定集（None=保留 tenant 全量）
}
```

```rust
// src/agent/loop_engine.rs —— enable_mcp 支持绑定集
pub struct McpBound { pub servers: Option<Vec<McpServerMeta>> } // None=tenant 全量（现状）
pub fn enable_mcp(&mut self, cfg: &AppConfig, bound: &McpBound) { ... }
// 首轮装配调用（原 load_and_register 处）：
//   match bound.servers {
//       Some(mcps) => load_and_register_for_agent(registry, db, &mcp_cfg, mcps).await?,
//       None       => load_and_register(registry, db, tenant_id, &mcp_cfg).await?,
//   }
```

```rust
// src/agent/external/skill/mod.rs —— build_manager 增绑定形态（不改现签名）
pub async fn build_manager_for_bound(
    ported: Vec<SkillMeta>,   // 已物化（沙箱 base_dir）的绑定 skill
    max_catalog: usize,
) -> Arc<SkillManager> {
    Arc::new(SkillManager::new(ported, max_catalog))
}
// SkillManager::catalog_section / activated_section 不改：它们已按 meta.name/description 注入（§12.4 技能 index + 正文），仅装配来源变化。
```

---

## 调用关系

```
gateway/worker 触发 run
   └─ build_persistent_engine(cfg, provider, hooks, conversation_id, ...)
        ├─ resolve_agent_for_conversation → AgentDef?
        ├─ (agent) 覆盖 system_prompt/model/budget
        ├─ skill 分支：materialize → SkillManager  → registry.register_activator
        └─ enable_mcp(cfg, bound)
             └─ LoopEngine.run() 首轮 → mcp 绑定集装配
```

---

## 设计要点

1. **后向兼容第一**：`conversation.agent_id = NULL` 时一律走"无 agent 绑定"现状路径（tenant 全量 skill/mcp + 默认 prompt/budget）。新语义只在显式绑定 agent 后生效——把 ADR-031 对存量会话的影响降到零。
2. **优先级：agent 覆盖会话基线**：代理定义（model/budget/system_prompt）只在 agent 存在时覆盖；缺省时「会话级已有字段」维持现状——不破坏现有 conversation 自带 model/system_prompt 路径。
3. **system_prompt 完整结构由 ContextBuilder 组装**（§12.4）：agent 的 `custom_system_prompt` 只占最末段；用户信息 / 工具 index / 技能 index 仍由既有 ContextBuilder 注入，本步骤只把"custom 段的来源"从固定 base 换成 AgentDef.system_prompt。
4. **软编排不实装强注入**（ADR-031 决策 2）：绑定 skill 仍靠 `activate_skill` 激活正文；本步骤 `catalog_section`（技能 index）已把绑定 skill 列进可用技能，模型自决是否激活——"不激活"属可接受偏差，不额外干预。
5. **装配失败降级不阻断**：agent_def 不可解析 / 全部 skill 拷贝失败 → warn 并回退现状装配（skill 是增强能力），agent-loop 永远照常跑（§12.1 loop 主体不被动摇）。

---

## 验收

- 绑定 agent 的会话：system_prompt 含 AgentDef.custom_system_prompt；技能 index 只列绑定 skill 且正文从沙箱读；mcp 只装配绑定 server。
- 未绑定 agent 的存量 conversation：完全等同改动前行为。
- `cargo test` 新增 engine 绑定解析单测（agent_id Some/None 两路）通过。