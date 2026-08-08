# 08 Skill 扩展层实现计划

> 依据 [skill-扩展层-方案设计](../../design/skill-扩展层-方案设计.md) 拆解。
> 本计划覆盖 skill 扩展层三阶段：**最小闭环（内置技能）→ 多租户管理 → 生态接入**。
> 不包含：Marketplace 建设、agent 自创 skill、非 Deno 脚本语言、自动版本升级。

> ⚠️ **前置条件（红线）**：本计划对应新机制引入（skill 扩展层），按 `coding-rule.md` §11 必须先经 `/mas-decision` 建档（ADR-008）并同步 `decisions/README.md` 索引，方可进入编码阶段。

---

## 目标

建成符合 Agent Skills 开放标准（agentskills.io）的 skill 扩展层：SKILL.md 格式解析与校验、三级渐进式披露（catalog 注入 system prompt → `activate_skill` 工具激活 → 资源按需加载）、内置/租户/远程三来源供给、CLI 管理命令。

验证命令：

```bash
cargo test                                  # 全部单元测试（含 skill 模块）
cargo run agent run "分析数据"               # 内存模式端到端（内置技能可被激活）
cargo run skill list                        # CLI 管理（阶段 2 起）
```

## 架构总览

```
src/
├── agent/
│   ├── external/skill/                     ← 本计划核心（新模块）
│   │   ├── mod.rs                          ← SkillManager：catalog + 激活状态 + 对外入口
│   │   ├── types.rs                        ← SkillMeta 等（实质在 shared/schema/skill.rs）
│   │   ├── parser.rs                       ← SKILL.md frontmatter 解析与校验
│   │   ├── loader.rs                       ← 目录扫描 → 技能清单
│   │   ├── builtin.rs                      ← 内置技能种子（幂等落盘）
│   │   ├── activator.rs                    ← activate_skill 工具（Tool trait）
│   │   └── store.rs                        ← agent_skills 表读写（经 shared 高层函数）
│   ├── context/builder.rs                  ← 改造：system prompt 追加 skill catalog/激活段
│   ├── tool/trait.rs                       ← 改造：ToolContext 增加 skills 字段
│   ├── loop_engine.rs                      ← 改造：持有 SkillManager、dispatch 前注入
│   └── mod.rs                              ← 接线：run_loop / build_registry
├── cli/
│   └── skill.rs                            ← 新增：mas skill 子命令（阶段 2）
├── shared/
│   ├── schema/skill.rs                     ← 新增：SkillMeta（纯数据，跨层共用）
│   ├── models/agent.rs                     ← 新增：AgentSkill Entity（阶段 2）
│   ├── db/skill_store.rs                   ← 新增：高层读写函数（阶段 2）
│   └── config/loader.rs                    ← 扩展：skill 配置项
└── migration/
    └── m20260807_000003_agent_skills.rs    ← 新增：agent_skills 建表（阶段 2）
```

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|---------|------|
| 01 | `01-config-and-schema.md` | 配置项扩展 + SkillMeta 共享类型 | 无 |
| 02 | `02-frontmatter-parser.md` | SKILL.md frontmatter 解析与校验 | 01 |
| 03 | `03-builtin-supply.md` | 内置技能种子 + 目录扫描 | 02 |
| 04 | `04-skill-manager-catalog.md` | SkillManager + system prompt 注入 | 03 |
| 05 | `05-activate-skill-tool.md` | activate_skill 工具实现与注册 | 04 |
| 06 | `06-integration-stage1.md` | 阶段 1 接线 + 端到端测试 | 05 |
| 07 | `07-db-store.md` | agent_skills 表 + 租户供给 | 02 |
| 08 | `08-cli-management.md` | mas skill 管理命令 + 信任/审计 | 06、07 |
| 09 | `09-remote-install.md` | 远程 Git URL 安装 + workspace 信任 | 07、08 |
| 10 | `10-user-activation-and-allowed-tools.md` | 用户显式激活（/skill-name）+ allowed-tools 执行期校验 | 05、06 |

## 依赖关系图

```
01 ──▶ 02 ──▶ 03 ──▶ 04 ──▶ 05 ──▶ 06   ← 阶段 1（最小闭环，主链）
                          │
             02 ──▶ 07 ──┴─▶ 08 ──▶ 09   ← 阶段 2/3（07 与 03~06 可并行开发）
```

- 主链 01→06 串行（每步都是下一步的输入）
- 07 只依赖 02（复用 parser/loader），可与 03~06 并行
- 09 依赖 07/08（需要 store + CLI 基础设施）

## 约定

- **依赖方向**：`agent/external/skill → shared` 单向；shared 新增类型不得反向引用 agent（ARCHITECTURE.md §3）
- **import**：跨模块绝对路径 `use crate::shared::...`；新子模块必须在对应 `mod.rs` 登记
- **错误处理**：`anyhow::Result<T>`；工具执行失败返回 `ToolResult::error`（不 panic、不中断 loop）
- **日志**：`tracing` 宏；frontmatter 校验 warn 不阻断加载
- **注释**：中文，公开项必须有 `///` 文档注释
- **Entity**：新建表用 `entity_base_with_tenant!` 宏；ID/时间戳经 `base::next_id()` / `base::now_millis()`
- **测试归口**：`src/test/unit/`（新文件 `skill.rs`；loop_engine 相关测试放 `loop_engine.rs`）
- **持久化红线**：LoopEngine 运行时写库一律经 `checkpoint()` 唯一入口（coding-rule §10.1）；skill 元数据读写属管理路径（CLI/上传），不经过 loop 运行时

## 关键设计决策（各步骤展开）

| 决策 | 内容 | 理由 |
|------|------|------|
| D1 | `SkillMeta` 放 `shared/schema/skill.rs` | shared/db 高层函数与 agent、CLI 三方共用，放 shared 避免反向依赖 |
| D2 | 激活状态存 `SkillManager`（`Mutex<HashSet>`）而非 Session | 工具只有 `ToolContext` 无 Session 访问权；恢复后激活丢失可接受（模型可重新激活） |
| D3 | `ToolContext.skills: Option<Arc<SkillManager>>`，LoopEngine dispatch 前补充 | Session 构造签名不变，既有测试零改动（`tool_context()` 默认 None） |
| D4 | 已激活技能正文由 `ContextBuilder` 每轮拼入 system prompt（非 tool_result 注入） | 技能是持久行为指导：天然免疫滑动窗口裁剪、跨 batch 保持、去重简单 |
| D5 | `ContextConfig.skills` 字段（`Option`，默认 None）承载 SkillManager | `LoopEngine::new` 签名不变，30+ 测试调用点仅 2 处需补字段 |
| D6 | `activate_skill` 名称参数用 JSON Schema enum 枚举全部技能名 | 防模型幻觉不存在的技能名（官方实现指南建议） |
| D7 | 无可用技能时不注册 `activate_skill` 工具 | 官方指引：不向模型展示空能力目录 |
| D8 | 内置技能以"种子常量 + 幂等落盘"供给 | 纯内存模式可跑（无需部署拷贝），loader 统一只扫目录 |
| D9 | 用户显式激活在 `LoopEngine::run` 入口拦截（决策 3 辅路径） | CLI / REPL / 未来 gateway 单点覆盖；不进 LLM 决策 |
| D10 | allowed-tools 执行期校验：声明清单从严、未声明默认策略、多技能交集、控制工具豁免 | 设计文档决策 5；安全最严防绕过 |

## 契约同步

本计划涉及新表（`agent_skills`）、新工具（`activate_skill`）、新 CLI 命令（`mas skill`）、新配置项——实现完成后由 `/mas-contract` 更新 `spec/`（database / migration / api），selfcheck 自动修补确定性清单。
