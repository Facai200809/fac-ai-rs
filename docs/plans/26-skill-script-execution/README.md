# 计划 26：run_skill_script —— Skill 捆绑脚本可信执行工具

> 依据：[ADR-035](../decisions/035-skill-script-execution-tool.md)
> 目标：新增内置工具 `run_skill_script`，让 skill 自带的 Python / Bash / Swift 脚本能在本机无阻塞运行（复用 `uv` / `python3` / `bash` / `swift`），同时守住三条 MUST 边界，不给 LLM 任意代码执行能力。

---

## 目标

一句话：skill 激活后，其 `scripts/` 目录下的可信脚本（`.py` / `.sh` / `.swift`）可由 LLM 通过 `run_skill_script` 在本机直跑，产物写 workspace，全程结构化接口、文件白名单、目录只读。

验证命令：`cargo test skill_script`（含单元 + 集成）+ `cargo build`。

---

## 架构总览

```
src/agent/external/skill/                  ← skill 专属能力归 skill 扩展层（与 activator 同层）
├── mod.rs                                 ← pub mod skill_script;登记 + re-export SkillScriptTool
└── skill_script.rs                        ← SkillScriptTool (Tool trait) —— 本计划核心
    内含私有函数（同文件承载，避免碎片）：
      ├─ resolve_script(base_dir, script)  ← 路径白名单（一层深 canonicalize）
      ├─ command_for(path, args, with)     ← 命令路由 + 结构化 argv（命令白名单）
      └─ run_command(routed, workspace)    ← 执行（超时 + 复用 builtin::truncate_text）

依赖链（单向，无环）：
SkillScriptTool.call
  ├→ (本层 ctx.skills: SkillManager).get_meta(skill)  → base_dir（白名单1：catalog 技能）
  ├→ resolve_script(base_dir, script)                 → scripts/<script>（白名单2）
  ├→ command_for(path, args, with)                    → 白名单命令 + argv 数组（MUST1）
  └→ run_command ← CWD=workspace, 超时, 复用 tool/builtin::truncate_text
```

依赖方向：`external/skill → agent::tool`（既有单向，activator 同款）`external/skill → tool/builtin`（仅截断函数，单向）；**不反向依赖**，无 `tool ↔ external/skill` 环。无 `agent → shared` 反向。

---

## 步骤索引表

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 1 | [01-skill-tool-skeleton.md](./01-skill-tool-skeleton.md) | SkillScriptTool 骨架 + 参数 schema（skill enum/script/args/with） | 无 |
| 2 | [02-skill-path-whitelist.md](./02-skill-path-whitelist.md) | 脚本路径白名单解析（`scripts/` 一层深 + canonicalize 拒绝越界） | 1 |
| 3 | [03-skill-command-argv.md](./03-skill-command-argv.md) | 命令路由 + 结构化 argv 构造（命令白名单，绝不拼 shell） | 1 |
| 4 | [04-skill-runner.md](./04-skill-runner.md) | 执行器：超时 + 输出截断 + ToolResult 回填 | 2, 3 |
| 5 | [05-registration-policy.md](./05-registration-policy.md) | 注册进 builtin 工具 + skill 激活默认策略放行 | 4 |
| 6 | [06-tests.md](./06-tests.md) | 单元 + 集成测试（三 MUST 断言）与 integration 登记 | 5 |
| 7 | [07-contract-sync-verify.md](./07-contract-sync-verify.md) | spec/agent-contract 工具清单同步 + 验收 | 6 |

---

## 依赖关系图

```
01 骨架 ─┬─→ 02 路径白名单 ──┐
         ├─→ 03 命令 argv  ──┬→ 04 执行器 → 05 注册/策略 → 06 测试 → 07 契约+验收
         └─→ (02,03) 可并行   ┘
```

`02` 与 `03` 无相互依赖，可并行开发。

---

## 约定

- 依赖方向：`src/agent/external/skill/skill_script.rs` 只引用 `crate::agent::tool`（Tool trait + `builtin::truncate_text`）与 `crate::shared::schema::chat::ToolResult`。不依赖 `tool/builtin/script`，避免与 `external/skill` 成环。（`external/skill → tool` 单向，激活工具同款）
- import：跨模块绝对路径；新子模块 `skill_script.rs` 必须在 `external/skill/mod.rs` 登记。
- 注释/文档：中文，`//!` 模块职责 + `///` 公开函数。
- 错误处理：`anyhow::Result`；工具层统一转 `ToolResult::error/ok`。
- 三个 MUST（复制自 ADR-035）：
  1. 结构化接口，绝不拼 shell 字符串（只传 argv 数组）
  2. 文件白名单（只执行 `scripts/` 一层深内已存在文件）
  3. `skills/` 目录只读（工具自身不写 skill 目录；CWD 与产物落 workspace）
- 测试归口：`src/test/unit/` + `integration/mod.rs` 登记（见 test-rule.md）。