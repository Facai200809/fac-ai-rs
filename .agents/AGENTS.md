# FacAI Agent 上下文

本项目遵循 `.agents` 通用 agent 目录约定，本目录是项目 agent 规则的**唯一事实源**（由原 `.qoder/` 迁移而来），供支持该约定的智能体读取。

> - `rules/*.md` 的 `trigger:` frontmatter 是 Trae / Qoder 系方言；Claude Code / Cursor 等只读正文，规则本身仍适用。
> - WorkBuddy 有自己的加载面（项目级技能 + 规则镜像 + 仓库根 `AGENTS.md`），对应副本在 `.workbuddy/`。**改动 `rules/` 或 `skills/` 后必须同步两侧**，同步办法与校验命令见 `.workbuddy/rules/README.md`。

## 目录结构

```
.agents/
├── AGENTS.md                          ← 本索引
├── rules/                             ← 始终生效的规则
│   ├── coding-rule.md                 ← 编码红线（依赖方向/import/错误处理/Entity/DTO/配置/注释/复用）
│   └── test-rule.md                   ← 测试代码规范（归口/拆分/命名/自检）
└── skills/                            ← 技能（SKILL.md 格式，按需加载）
    ├── facai-decision/                  ← 决策存档（ADR 创建与更新，同步索引）
    ├── facai-plan/                      ← 生成分步骤实现计划
    ├── facai-coding/                    ← 按计划落地为可编译代码（自动调用 facai-selfcheck 闭环）
    ├── facai-contract/                  ← 行为契约更新方法论（冲突检查 + 按用户语义更新 spec/）
    ├── facai-selfcheck/                 ← 代码自检（依赖红线 + 编译 + 测试 + 契约自动修补）
    ├── facai-review/                    ← 语义审核（计划/代码独立审读，计划冲突提问、代码冲突直改）
    └── facai-bug-fix/                   ← 会话 Bug 定位（按 conversation_id 交叉核对 dbx 库 + logs/mas.log + workspace/conv-{id}）
```

## 规则

- `rules/coding-rule.md`：`trigger: always_on`——编写或修改任何 `.rs` 文件前必须遵守
- `rules/test-rule.md`：`trigger: model_decision`——编写测试代码时必看

## 技能

- `/facai-decision`：维护 `decisions/` 决策存档（ADR 新建/修订 + 总纲索引同步），新决策/设计/改造必须先建档（`rules/coding-rule.md` §11 红线）
- `/facai-plan`：依据 `decisions/` 的 ADR（决策依据）与 `docs/design/` 历史方案正文，在 `docs/plans/` 生成分步骤实现计划（伪代码 + 接口定义，不含实现）
- `/facai-coding`：依据 `docs/plans/` 下的计划文档落地为可编译代码，完成后自动调用 facai-selfcheck 自检
- `/facai-contract`：行为契约更新方法论——检查契约冲突，按用户最新语义解决（最新决策直接更新，不确定询问用户），更新 spec/ 并验证
- `/facai-selfcheck`：运行 `.agents/skills/facai-selfcheck/scripts/selfcheck.sh` 对「新代码」执行自动化自检（契约缺失自动修补）并订正至全部通过；**不自动提交推送**，由用户另行决定
- `/facai-review`：独立语义审核计划与代码——从业务视角核对是否符合用户预期决策；计划冲突向用户提问，代码冲突直接修复（以架构与规则为准）

## 关键约定

- 依赖方向：`agent → shared`，`use crate::` 路径只能往下走（`rules/coding-rule.md` §1，红线）
- 测试归口：`src/test/` 模块树，禁止业务源码散落测试（`rules/test-rule.md` §1，红线）
- 决策存档：新决策/设计/改造必须经 `/facai-decision` 写入 `decisions/` 并同步索引（`rules/coding-rule.md` §11，红线）
- 架构全景：`ARCHITECTURE.md`
- 行为契约：`spec/`（api / auth / database / migration）
- 实现计划：`docs/plans/`
- 决策存档：`decisions/`（ADR 编号模式）
