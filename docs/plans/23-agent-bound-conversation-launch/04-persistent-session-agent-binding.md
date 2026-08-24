# 步骤 4：持久化会话装配绑定 agent（worker 主链路）

> 文件：`src/agent/repl.rs`
> 依赖：[步骤 3](./03-runtime-cfg-resolver.md)（`resolve_runtime_cfg`）

---

## 目标

让线上主链路 `AgentSession::new_persistent` 装配按会话绑定的 agent：复用 `resolve_runtime_cfg`，据此决定 provider 的 model、skill 装配集、mcp 绑定集与 base_prompt/预算。未绑定则维持现状。**这是本次改造的核心落点（CLI 调试路径本轮不动）。**

---

## 模块结构

```
src/agent/repl.rs   ← new_persistent 重构：ctx 前置 → resolve_runtime_cfg → 绑定装配
```

---

## 核心定义

```rust
// agent/repl.rs —— new_persistent 重构后初始化顺序（伪代码，函数体以 {} 占位）
pub async fn new_persistent(cfg: &AppConfig, conversation_id: i64) -> anyhow::Result<Self> {
    let hooks = build_hooks();
    let db = crate::shared::db::connector::connect(&cfg.database).await?;
    // ① 先建对话上下文（解析 tenant/user/agent_id/model）
    let ctx = crate::agent::store::ConversationContext::new(db.clone(), conversation_id).await?;
    // ② 装配决策：绑定 agent / 模型覆盖 / base_prompt / 预算
    let rt = crate::agent::resolve_runtime_cfg(
        &ctx, cfg.agent.max_turns, cfg.agent.max_cost_usd,
    ).await?;
    // ③ provider 按模型覆盖构造
    let provider = crate::agent::provider::build_provider_with_model(
        &cfg.agent.llm, rt.model_override.as_deref(),
    )?;
    // ④ registry（记忆注入 DB）
    let mut registry = build_registry(cfg, Some(db.clone()));
    // ⑤ 技能装配：绑定 → materialize_skills + build_manager(沙箱)；未绑定 → build_skills(租户现状)
    let skills = match &rt.agent_def {
        Some(def) => {
            let materialized = crate::agent::external::agentdef::materialize_skills(&session_workspace, &def.skills).await?;
            build_skills_for_bound(cfg, &mut registry, materialized).await?   // 复用既有绑定装配入口
        }
        None => crate::agent::build_skills(cfg, &mut registry, Some(&db), ctx.tenant_id()).await?,
    };
    // ⑥ Session 用 rt.base_prompt + rt 预算，而非固定 MASTER/session_config 默认
    let mut session = Session::new(
        session_config_with(cfg, &rt),   // base_prompt=rt.base_prompt, max_turns/cost 取 rt
        conversation_id, ctx.tenant_id(), ctx.user_id(),
    );
    session.ensure_workspace().await?;
    // ⑦ 流式 sink + LoopEngine + MCP + cancel（逻辑不变）
    let sink: Arc<dyn StreamEventSink> = /* 既有 RedisStreamSink 构造 */;
    let mut engine = LoopEngine::new(provider, registry, hooks, Some(ctx), sink, ctx_cfg);
    if cfg.agent.mcp_enable {
        let bound = rt.agent_def.as_ref().map(|d| d.mcps.clone());
        engine.enable_mcp(cfg, bound);   // Some(bound) → 仅绑定清单；None → tenant 全量（现状）
    }
    // cancel / Self 装配同现状 ...
    Ok(Self { engine, session, mode: ..., db: Some(db), cancel })
}
```

---

## 调用关系

```
AgentSession::new_persistent (worker 主链路 /agent/repl.rs)
        │  conversation_id
        ▼
ConversationContext::new ── ① 身份/绑定
        ▼
resolve_runtime_cfg ── ② 装配决策(agent_def/model_override/prompt/预算)
        ├──③ build_provider_with_model(override)
        ├──④ build_registry(DB)
        ├──⑤ skills: 绑定→materialize+build_skills_for_bound / 未绑→build_skills(租户现状)
        ├──⑥ Session(base_prompt=rt, 预算=rt)
        └──⑦ enable_mcp(cfg, rt.agent_def?.mcps) + cancel
```

---

## 设计要点

1. **初始化顺序必须调整**：现 `new_persistent` 第一行就 `build_provider(&cfg.agent.llm)`（[repl.rs](../../../src/agent/repl.rs#L99)），此时还不知会话绑定与 model。改造为「**先 ctx → 再 resolver → 再 provider**」，model 才能命中 agent / conversation 覆盖。装配分支（skills/mcp/prompt/预算）对齐 `build_persistent_engine` 既有写法。
2. **核心落点（worker）**：`new_persistent` 从此消费 `resolve_runtime_cfg`，装配绑定 agent 的能力面，解决线上「/chat 不消费 agent」的问题。CLI 调试路径本轮不动（用户界定范围），后续如需再收敛。
3. **复用既有绑定装配**：绑定 skill 用 ADR-031 已有的 `materialize_skills`（拷贝进 conversation 沙箱）+ 既有 `build_skills_for_bound`；mcp 复用 `enable_mcp(cfg, Some(bound))`（[loop_engine.rs](../../../src/agent/loop_engine.rs#L250-L261) 已支持 `Some` 绑定集）。绝不另造装配实现。
4. **未绑定保持现状**：`rt.agent_def == None` 时 skills 走 `build_skills`（租户合并）、mcp 走 `enable_mcp(cfg, None)`（tenant 全量）、prompt=MASTER、model 由 `rt.model_override`（conversation.model 或 cfg 默认）决定——存量会话行为零变化。
5. **空 model 强约束透传**：resolver 对「绑定且 agent.model 为空」返回 Err，`new_persistent` 直接 `?` 上抛，worker 侧 run 失败 → 用户可见明确错误，不静默回退（ADR-032 决策 3）。
6. `chat` / `resume` 靠 `<self.db, conversation_id>` 重新 `ConversationContext::new`，不受装配改动影响；本步不改这两条路径。