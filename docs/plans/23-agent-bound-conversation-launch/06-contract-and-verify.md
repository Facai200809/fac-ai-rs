# 步骤 6：契约同步与验收

> 文件：`spec/api-contract.md`、`spec/agent-contract.md`、`spec/database-contract.md`（按需）、`decisions/032-*.md`（已建档）
> 依赖：[步骤 1](./01-create-request-and-handler.md)-[步骤 5](./05-tests.md)

---

## 目标

让行为契约与代码变更一致：同步对话创建接口请求/响应新增 `agent_id` 字段、运行时装配绑定语义；核对无新增表/列（`conversation.agent_id` 已在 ADR-031 建列）则 database-contract 幂等；最后跑 selfcheck 全量验收。

---

## 模块结构

```
spec/
├── api-contract.md      ← POST /conversation/create 请求体增 agent_id(optional)；响应体 Conversation 增 agent_id
├── agent-contract.md    ← §装配 描述「绑定 agent 时按 agent_def 装配 skill/mcp/model/prompt；未绑定维持现状」
└── database-contract.md ← 核对 conversation.agent_id 已登记（ADR-031）；无新增即幂等
decisions/032-agent-bound-conversation-launch.md  ← 已建档（本计划依据）
```

---

## 核心定义（契约条目增改点，由 `/facai-contract` 执行）

```markdown
api-contract.md
- POST /conversation/create 请求体：
    agent_id?: i64  // 可选；None=不绑定走现状；绑定需存在/启用/归属匹配
- POST /conversation/create 响应（Conversation）：
    agent_id?: i64  // 序列化为 string（雪花 ID，ADR-015）

agent-contract.md
- 持久化会话装配：绑定 agent 时，provider.model = agent.model（必填非空），
  技能/mcp 按 agent 绑定集装配，base_prompt 追加 agent.custom_system_prompt，
  预算取 agent.max_turns/max_cost_usd（非 0 时）；未绑定维持 tenant 全量 + MASTER + conversation.model。
- 强约束：绑定 agent 且 model 为空 → 装配报错（不静默回退）。
```

---

## 调用关系

```
changes in spec/ (经 facai-contract 更新)
        ⇕
selfcheck.sh --fast   (契约缺失自动修补 + 编译 + 测试 + 依赖红线)
        │
        ▼
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh   ← 全量验收
cargo test && cargo clippy                                  ← 补充验证
```

---

## 设计要点

1. **契约动作经 `/facai-contract`**：本步骤变化属「有明确依据」类（ADR-032 已定），直接更新对应 spec；冲突判定与验证闭环走技能，不手工改写。
2. **database-contract 幂等**：本次不改表结构（`conversation.agent_id` 建于 ADR-031），无新增表/列则无需登记；若 selfcheck 提示缺失再补。本计划也**不删** `conversation.model`（ADR-032 决策 3：字段保留，仅未绑定时生效）。
3. **决策同步已完成**：ADR-032 已建档并同步索引（本计划开头即依据），无需重复建档。
4. **验收命令**（自检 §9 / §11 / §12 + 测试）：
   ```bash
   cargo test            # 全量单测+集成（含步骤 5 新用例）
   cargo clippy          # 无新增告警
   # 依赖方向红线（应无输出）
   grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/
   # 决策登记自检（应无输出）
   ls decisions/*.md | grep -v TEMPLATE | grep -v README | while read f; do grep -q "$(basename $f)" decisions/README.md || echo "未登记索引: $f"; done
   bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast
   ```
5. 若 selfcheck 对「绑定空 model 报错」「归属降级」等行为触发 WARN（非确定性），按 facai-contract 语义处理：能在 ADR-032 找到依据则直接定稿，否则询问用户。

---

## 验收通过标准

- `cargo test` 全部通过（含新 resolver / provider / chat_handler / worker_smoke 用例）
- `cargo clippy` 无新增告警；selfcheck.sh 通过（无未登记契约、无依赖越界）
- 线上 `/chat`：创建对话传 `agent_id` → 该会话按 agent 装配；不传 → 维持现状
- openapi.yaml 重新生成后 `POST /conversation/create` 含 agent_id 字段（若 create 改独立 handler，确保仍走 Endpoint 框架采集）