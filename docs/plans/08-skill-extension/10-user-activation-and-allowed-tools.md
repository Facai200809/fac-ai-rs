# 步骤 10：用户显式激活 + allowed-tools 执行期校验

> 文件：`src/agent/external/skill/mod.rs`、`src/agent/loop_engine.rs`、`src/test/unit/skill.rs`
> 依赖：[步骤 5](./05-activate-skill-tool.md)、[步骤 6](./06-integration-stage1.md)
> 修订：2026-08-08（mas-review）——ADR-008 决策 3 辅路径「用户显式激活」与设计文档决策 5「allowed-tools 从严」补齐实现，ADR 与 spec 同步修订

---

## 目标

补齐 ADR-008 决策 3 的辅路径（用户显式激活）与设计文档决策 5 的 allowed-tools 执行期校验，闭环决策 → 计划 → 代码 → 契约的完整承接。

---

## 核心定义

### agent/external/skill/mod.rs

```rust
/// 校验工具调用是否被已激活技能允许（allowed-tools 从严，设计文档决策 5）
///
/// 规则：
/// - 无已激活技能 → 放行（无技能上下文，行为与现状一致）
/// - `activate_skill` 与控制工具（`finish` / `ask_user`）→ 放行（激活机制与循环控制不受限）
/// - 每个已激活技能按各自策略校验，全部通过才放行（任一技能禁止即拦截）：
///   - 声明了 `allowed-tools` → 仅允许清单内工具
///   - 未声明 → 默认策略：全部只读工具 + `run_script`
pub fn check_tool_allowed(&self, tool_name: &str, is_read_only: bool) -> Result<(), String>;

/// 用户显式激活解析（ADR-008 决策 3 辅路径）：输入以 `/技能名` 开头时直接激活，不进 LLM 决策
///
/// - 输入不以 `/` 开头、或 `/` 后首词不是 catalog 内技能名 → None（走正常路径）
/// - 命中 → `Some((技能名, 剩余文本))`；剩余为空时以技能名作为用户消息
pub fn user_activation(manager: &SkillManager, input: &str) -> Option<(String, String)>;
```

- `SkillManager` 增加 `policies: Mutex<HashMap<String, Option<Vec<String>>>>`（技能名 → allowed-tools 清单；None = 未声明）。
- `activate()` 首次激活时从 frontmatter 提取 `allowed-tools`（空格分隔）存入 policies。

### agent/loop_engine.rs

```rust
// run() 入口（用户显式激活，决策 3 辅路径）：
//   effective_input = 输入以 /技能名 开头且激活成功 → 剩余文本；否则原输入
//   （激活正文经 system prompt 注入，消息历史写剩余文本）

// execute_single_tool Allow/Modify 分支（allowed-tools 校验，决策 5）：
//   ctx.skills 存在时：check_tool_allowed(name, tool.read_only())
//      Ok → 执行工具；Err → ToolResult::error（不执行、不 panic、loop 继续）
```

---

## 调用关系

```
用户输入 "/data-analysis 分析数据"
    ▼
LoopEngine::run → user_activation(manager, input) → activate(name)  （决策 3 辅路径）
    ▼
首轮 REASON：system prompt 已含激活正文段；用户消息 = "分析数据"
    ▼
模型调用工具（如 write_data）→ execute_single_tool → check_tool_allowed
    ├─ 未激活技能 / 控制工具 / 清单内 → 执行
    └─ 清单外 → ToolResult::error（白名单拦截，反馈模型自我修正）
```

---

## 设计要点

1. **拦截点选 `LoopEngine::run` 而非各 CLI 入口**：CLI `agent run`、REPL `chat`、未来 gateway 全部经此单一入口，一处拦截全覆盖（设计文档「入口层拦截」的运行时收敛实现）。
2. **激活失败不阻断**：`/技能名` 激活失败（文件缺失等）仅 `warn!` 并按普通输入处理——技能是增强能力（延续步骤 6 装配容错语义）。
3. **默认策略含控制工具豁免**：`finish` / `ask_user` 是循环控制语义，若被默认策略（只读 + run_script）拦截会导致循环无法结束——必须豁免，与「工具挂起信号」契约一致。
4. **多技能取交集**：任一已激活技能禁止即拦截——安全最严，防止「技能 A 未声明限制、技能 B 诱导调用危险工具」绕过；语义写入 spec/agent-contract.md。
5. **校验在 PreToolUse hook 之后**：hook 放行/修改后的参数继续走白名单校验（与 hook 同层、互不替代）；未知工具先报「未知工具」不经过白名单。
6. **`user_activation` 大小写敏感**：技能名规范为小写字母数字+连字符，`/DATA-ANALYSIS` 不匹配 → 走正常路径（模型可经 activate_skill 工具激活）。

---

## 验收

- [ ] `cargo test skill`：user_activation 前缀命中/未知技能/非前缀各用例；check_tool_allowed 未激活放行、声明清单拦截、默认策略、控制豁免、多技能交集用例
- [ ] `cargo test skill`：集成用例——`/技能名` 输入首轮 system prompt 即含激活正文、用户消息为剩余文本；白名单拦截结果作为 tool_result 反馈模型
- [ ] `mas agent run "/data-analysis 分析数据"` 首轮推理即带技能正文（人工验证，需 LLM）
- [ ] 契约同步：`spec/agent-contract.md` Skill 扩展节新增「用户显式激活」「allowed-tools 执行期校验」小节；ADR-008 修订记录追加两条
