# AGENTS.md —— WorkBuddy 项目上下文

FacAI（`fac-ai-rs`，原 MAS-Rust）：Rust + sea-orm 的智能体服务，三层架构（入口层 → 应用层 `agent/gateway/worker/migration` → 共享层 `shared/`），依赖只能从上层指向下层。

本文件是 `.agents/` 在 WorkBuddy 侧的对应物。**WorkBuddy 不会自动加载 `rules/`**（那是 Trae / Qoder 系的 `trigger:` 机制），规则需由技能与 `AGENTS.md` 显式引用才生效。仓库根另有精简版 `AGENTS.md`（WorkBuddy / Claude Code 会自动读取）。

## 目录

```
.workbuddy/
├── AGENTS.md            ← 本文件（索引 + 硬约束 + 同步义务）
├── memory/              ← 工作区记忆（每日日志 + 长期约定）
├── rules/               ← .agents/rules/ 的镜像，见 rules/README.md
└── skills/              ← 7 个 facai-* 技能的适配副本
```

## 技能清单

| 技能 | 触发场景 |
|---|---|
| `facai-decision` | 新决策 / 设计 / 改造 → 建或改 `decisions/` ADR 并同步索引 |
| `facai-plan` | 生成 `docs/plans/` 分步骤实现计划（伪代码 + 接口定义，不含实现） |
| `facai-coding` | 按计划落地为可编译代码，完成后自动跑 facai-selfcheck |
| `facai-contract` | 行为契约（`spec/`）冲突检查与更新方法论 |
| `facai-selfcheck` | 自动化自检：依赖红线 + 编译 + 测试 + 契约自动修补 |
| `facai-review` | 独立语义审核计划与代码（不采信执行者报告） |
| `facai-bug-fix` | 按 `conversationId` 交叉核对 DB / `logs/mas.log` / `workspace/conv-{id}` 定位 bug |

## 与用户级技能的分工

用户级另有 `facai-rs-governed-change`（跨环节整体配方），与本目录技能触发词有重叠，按粒度选：

- **整个改动走一遍**（线上会话排查 + ADR 建档 + 编码 + 契约同步 + 自检 + 提交推送 + 部署运维）→ `facai-rs-governed-change`
- **只做某一个环节** → 本目录对应的 `facai-*`
- 本目录技能**不含**部署与推送操作，外部动作一律先报方案等确认

## 硬约束（改代码前必读）

- **依赖方向**：`use crate::` 只能往下走。`shared/` 不得引 `agent`/`gateway`/`worker`/`cli`；叶子模块（`config`/`schema`/`logger`/`auth`/`policy`）之间不得互引；`models/` ↔ `db/` 不得互引
- **决策存档**：新决策 / 设计 / 改造必须先经 `facai-decision` 建档并同步 `decisions/README.md` 索引——未建档不得进入计划或编码
- **测试归口**：测试放 `src/test/`（或模块末尾内联 `mod tests`），禁止散落在业务源码
- **行为契约**：改动 `models`/`db`/`schema`/`handler`/`middleware`/`auth`/`agent`/`migration` 后必须检查 `spec/` 是否同步
- **提交前自检**：

```bash
bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh --fast   # 静态检查，秒级
bash .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh          # 含 cargo check
```

退出码 `0` = 通过（可能含 WARN），`1` = 有 FAIL 必须修复。自检只做检查与订正，**不自动提交推送**。

## 同步义务（.agents 是唯一事实源）

`.workbuddy/` 下的内容全部派生自 `.agents/`。改动 `.agents/` 后必须同步：

| 改动对象 | 同步方式 |
|---|---|
| `rules/*.md` | 覆盖复制 + 路径前缀替换，见 `rules/README.md` |
| `skills/facai-selfcheck/scripts/selfcheck.sh` | 覆盖复制 + 路径前缀替换（`perl -pi -e 's\|\.agents/\|.workbuddy/\|g'`） |
| `skills/*/SKILL.md` | 覆盖复制后重做适配：命令路径 `.agents/skills/` → `.workbuddy/skills/`、规则引用 `.agents/rules/` → `.workbuddy/rules/`、`TodoWrite` → `TaskCreate` |

校验（都应无输出）：

```bash
diff .agents/rules/test-rule.md .workbuddy/rules/test-rule.md
diff <(perl -pe 's|\.workbuddy/|.agents/|g' .workbuddy/rules/coding-rule.md) .agents/rules/coding-rule.md
diff <(perl -pe 's|\.workbuddy/|.agents/|g' .workbuddy/skills/facai-selfcheck/scripts/selfcheck.sh) .agents/skills/facai-selfcheck/scripts/selfcheck.sh
```

> `facai-bug-fix/SKILL.md` 中的 `.agents/skills/` 指 **facai 运行时会话沙箱**（`workspace/conv-{id}/.agents/skills/`），不是本次复制目标，**不要改**。

## 项目文档地图

| 内容 | 位置 |
|---|---|
| 架构全景（模块边界、依赖方向） | `ARCHITECTURE.md` |
| 行为契约（agent / api / auth / database / migration） | `spec/` |
| 决策存档（ADR，编号模式） | `decisions/` |
| 实现计划 | `docs/plans/` |
| 历史方案正文（只减不增） | `docs/design/` |
| 外部方案调研 | `docs/research/` |
