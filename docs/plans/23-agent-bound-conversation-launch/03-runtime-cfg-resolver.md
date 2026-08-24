# 步骤 3：运行时装配决策（resolver）与 CLI 路径落地

> 文件：`src/agent/store.rs`、`src/agent/mod.rs`
> 依赖：[步骤 2](./02-provider-model-override.md)（用 `build_provider_with_model`）

---

## 目标

抽出 worker 在线链路的「会话级运行时装配决策」`resolve_runtime_cfg`：解析 conversation 绑定 agent → 归属校验 + 解析 `AgentDef` → 输出最终 `base_prompt` / 预算 / 模型覆盖。**本步骤产出 worker（`new_persistent`）专用的装配决策源；CLI 的 `build_persistent_engine` 保留现状不改（调试工具，用户明确本轮不纳入，其既有绑定装配可继续用）。**

---

## 模块结构

```
src/agent/
├── store.rs    ← ConversationContext 增 model 缓存 + model() 访问
├── mod.rs      ← 新增 AgentRuntimeCfg + resolve_runtime_cfg()（worker 装配决策；不改 build_persistent_engine）
└── repl.rs     ← new_persistent 调用（见步骤 4）
```

---

## 核心定义

```rust
// agent/store.rs —— ConversationContext 扩展
pub struct ConversationContext {
    // ...既有 db/conversation_id/tenant_id/user_id/agent_id...
    /// 缓存的会话级 model（从 conversation 记录一次性解析；未绑定时生效）
    model: String,
}
impl ConversationContext {
    pub async fn new(db: DatabaseConnection, conv_id: i64) -> anyhow::Result<Self> { /* 多读 conv.model 缓存 */ }
    /// 会话级 model（未绑定时生效；可能为空，由 resolver 决定兜底）
    pub fn model(&self) -> &str { &self.model }
}
```

```rust
// agent/mod.rs —— 装配决策输出
/// 会话级运行时装配决策（ADR-032）。`agent_def = None` 表示未绑定/降级为现状。
pub(crate) struct AgentRuntimeCfg {
    /// 解析到的 agent 定义（None = 未绑定或降级，走现状装配）
    pub agent_def: Option<AgentDef>,
    /// 最终 base 系统提示词
    pub base_prompt: String,
    /// 轮次上限（0 = 无限制）
    pub max_turns: usize,
    /// 成本上限（美元，0 = 无限制）
    pub max_cost_usd: f64,
    /// 模型覆盖（Some = 用此模型构建 provider；None = 用 cfg 默认）
    pub model_override: Option<String>,
}

/// 解析会话运行时装配决策：绑定 agent → 归属校验 → resolve_def → 模型/提示词/预算
///
/// 模型优先级（ADR-032 决策 3）：
///  绑定且 agent.model 非空 → Some(agent.model)
///  绑定但 agent.model 为空 → Err（强约束，不静默回退）
///  未绑定 → conversation.model 非空 → Some；否则 None（调用方用 cfg 默认）
pub(crate) async fn resolve_runtime_cfg(
    ctx: &store::ConversationContext,
    default_max_turns: usize,
    default_max_cost_usd: f64,
) -> anyhow::Result<AgentRuntimeCfg> { ... }
```

`resolve_runtime_cfg` 内部逻辑（伪代码，不写实现体）：

```
match ctx.agent_id() {
    None => {
        // 未绑定：现状装配。prompt=MASTER；预算=默认；model=conversation.model 非空则覆盖
        AgentRuntimeCfg { None, MASTER, 默认, 默认,
            model_override = ctx.model().非空 ? Some : None }
    }
    Some(id) => {
        let def = resolve_def(ctx.db, id).await?;       // 已含 soft-delete/disabled 降级
        match def {
            None => // resolve_def 已降级（不存在/禁用）→ 视同未绑定，但 model 仍按 conversation.model
                    { AgentRuntimeCfg { None, MASTER, 默认, 默认, ctx.model 覆盖 } },
            Some(def) => {
                // 归属加固（深路径校验，create 已拦截但此处作权威门禁）
                校验 def.meta.tenant_id == ctx.tenant_id()
                    且 def.meta.owner_user_id ∈ { ctx.user_id(), 0 }
                    不符 → warn + 降级为未绑定；
                if def.meta.model.is_empty() { return Err(bail!("agent {} model 为空", id)); }
                AgentRuntimeCfg { Some(def), base_prompt = 合成(def), 
                    max_turns = def.meta.max_turns 非0 ? 覆盖 : 默认,
                    max_cost_usd = 同理, model_override = Some(def.meta.model) }
            }
        }
    }
}
```

`build_persistent_engine`（CLI）本轮不改：其 `resolve_agent_for_conversation + base_prompt/预算 + materialize/build_skills_for_bound + enable_mcp` 已被 [mod.rs](../../../src/agent/mod.rs#L162-L209) 覆盖，保持作为 CLI 现状；worker 的 `new_persistent` 经由步骤 4 复用与本 resolver 同源的装配分支，各自职责清晰。

---

## 调用关系

```
ConversationContext::new(db, conv_id)
        │  缓存 agent_id + model
        ▼
resolve_runtime_cfg(ctx, 默认预算)                      (agent/mod.rs)
        │  ├─ None → 现状（MASTER + conversation.model→cfg 默认）
        │  └─ Some → resolve_def + 归属加固 + 空 model 报错
        ▼  AgentRuntimeCfg
new_persistent (worker 在线链路，步骤 4)
        └─ build_provider_with_model / build_skills / enable_mcp(bound) / rt.base_prompt
```

> CLI 的 `build_persistent_engine` 本轮不接本 resolver（调试工具，用户已界定本轮范围），保持现状。

---

## 设计要点

1. **归属门禁（worker 权威）**：归属校验放在 resolver（运行时装配正确性），与 create 的 API 安全校验构成双层保险。与既有 `resolve_def`「禁用/软删降级为 None」语义衔接：归属不符同样降级为未绑定，保证会话可跑而非报错（仅空 model 属产品过错 → 升为 Err）。注：CLI 路径本轮未接入本 resolver，其历史行为保持，不扩权。
2. **base_prompt 合成**：未绑定 → MASTER（现状）；绑定 → 在 MASTER 基础上，末尾追加 agent 的 custom_system_prompt 作为指导主体段（沿用 ADR-031 装配语义，拼接规则与现有 `build_persistent_engine` 产成一致）。
3. **预算覆盖**：agent 的 max_turns / max_cost_usd 非 0 时覆盖全局默认（ADR-031 预算语义）；0 表示沿用默认，不吞掉全局限制。
4. **model 来源落点**：resolver 只输出「覆盖值」，真正构造仍走步骤 2 的 `build_provider_with_model`，职责单一不重复。
5. **保持 10.1 checkpoint 红线**：本步只改装配（provider/skill/mcp/prompt/预算），不改 LoopEngine 的持久化写入口。