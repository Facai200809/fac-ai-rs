# AGENTS.md —— 项目上下文入口

FacAI（`fac-ai-rs`，原 MAS-Rust）：Rust + sea-orm 的智能体服务，三层架构（入口层 → 应用层 `agent/gateway/worker/migration` → 共享层 `shared/`），**依赖只能从上层指向下层，严禁反向**。

## 文档与规则在哪

| 用途 | 位置 |
|---|---|
| 架构全景（模块边界、依赖方向） | `ARCHITECTURE.md` |
| 规则（唯一事实源） | `.agents/rules/` —— `coding-rule.md` 常驻、`test-rule.md` 写测试时看 |
| 技能（唯一事实源） | `.agents/skills/` —— facai-decision / plan / coding / contract / selfcheck / review / bug-fix |
| WorkBuddy 侧副本与详细指引 | `.workbuddy/`（项目级技能 + 规则镜像 + `.workbuddy/AGENTS.md`） |
| 行为契约 | `spec/`（agent / api / auth / database / migration） |
| 决策存档 | `decisions/`（ADR 编号模式，`README.md` 有总纲索引） |
| 实现计划 | `docs/plans/` |
| 历史方案正文（只减不增） | `docs/design/` |

## 硬约束（改动前必读）

- **依赖方向**：`use crate::` 只能往下走。`shared/` 不得引 `agent`/`gateway`/`worker`/`cli`；叶子模块（`config`/`schema`/`logger`/`auth`/`policy`）之间不得互引；`models/` ↔ `db/` 不得互引
- **决策存档**：新决策 / 设计 / 改造必须先经 facai-decision 建档并同步 `decisions/README.md` 索引，未建档不得进入计划或编码
- **测试归口**：测试放 `src/test/`（或模块末尾内联 `mod tests`），禁止散落在业务源码
- **行为契约**：改动 `models`/`db`/`schema`/`handler`/`middleware`/`auth`/`agent`/`migration` 后必须检查 `spec/` 是否同步
- **提交前自检**：

```bash
bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh --fast   # 静态检查，秒级
bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh          # 含 cargo check
```

（等价脚本在 `.agents/skills/facai-selfcheck/scripts/selfcheck.sh`，两侧同源。）自检只做检查与订正，**不自动提交推送**；推送属对外动作，先报方案等确认。

## 同步约定

`.agents/` 是规则与技能的**唯一事实源**，`.workbuddy/` 是其派生副本。改动 `.agents/` 后按 `.workbuddy/AGENTS.md` 的同步义务表处理，并跑其中的校验命令。

完整规则见 `.agents/rules/coding-rule.md`；目录约定索引见 `.agents/AGENTS.md`。
