# 步骤 7：契约同步与验收

> 文件：`spec/agent-contract.md`（更新工具清单与 skill 策略描述）
> 依赖：[步骤 6](./06-tests.md)（实现与测试就绪）

---

## 目标

按 `facai-contract` 方法论把新增工具与策略变化同步进行为契约 `spec/agent-contract.md`，并给出最终验收方式。

---

## 契约变更点

在 `spec/agent-contract.md` 的「工具清单」表（约 §600）追加一行：

```
| `run_skill_script` | script | ✗ | | 执行技能 scripts/ 下捆绑脚本；白名单技能名+文件名+命令；结构化 argv；CWD workspace |
```

并把 skill 默认策略描述（约 §693）从「全部只读工具 + `run_script`」更新为「全部只读工具 + `run_script` + `run_skill_script`」，同步 `check_tool_allowed` 的文档注释。

关联最小契约点（核对，不新增表）：
- 路径操作以 `ctx.workspace` 为根（§592）→ 本工具 CWD=workspace 一致，无需改。
- 工具清单 enum（若契约有固定枚举）需补充 `run_skill_script`。
- `register_builtin_tools` 描述（§658）说明：`run_skill_script` 由 `SkillManager::register_skill_script` 注册，非 `register_builtin_tools`；catalog 空不注册。

---

## 验收

```bash
cargo build                                  # 编译通过
cargo test skill_script                      # 单元 + 集成（三 MUST 断言）通过
cargo test check_tool_allowed                # 默认策略放行回归
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast   # 依赖红线/契约自动修补
```

手工端到端（选做，`trae-pptx` 为例）：`activate_skill(pptx)` 后调用 `run_skill_script({skill:"pptx", script:"extract_pptx.py", args:["deck.pptx"]})`，确认脚本在 workspace 内执行并返回结果、`skills/` 目录未被写入。

---

## 调用关系

```
spec/agent-contract.md                          ← 本步骤更新
自检：selfcheck.sh --fast
  └→ 依赖方向红线 + cargo 编译 + 测试 + 契约确定性缺失自动修补
```

---

## 设计要点

1. **契约是行为快照**：`run_skill_script` 的"白名单技能名/文件名/命令 + 结构化 argv + CWD workspace"三条 MUST 全部落成契约句，防止未来实现偏离 ADR-035。
2. **默认策略描述同步**：契约与代码 `check_tool_allowed` 注释必须一致，避免策略文本与实现漂移（facai-contract 冲突检查会捕捉这种差异）。
3. **不做 DB/migration 变更**：本工具纯 agent 内能力，无新表、无 schema 类型、无 API 端点，因此契约变更仅限 `agent-contract.md`，不触碰 api/database/migration/auth 契约。
4. **交给 `facai-contract` 技能执行更新**：按 coding-rule §12，契约更新动作走 `/facai-contract`（含冲突检查 + 验证闭环），本步骤只给出变更点；`facai-selfcheck` 的 A-B 确定性缺失自动修补兜底。