# FacAI 决策存档（Decision Archive）

> 本目录以 ADR（Architecture Decision Record）形式归档项目的关键决策：**"为什么这么做"**。
> 实现细节与步骤不写在这里，归 `docs/plans/`；历史方案调研归 `docs/research/`。

## ADR 约定

- **命名**：`NNN-主题.md`，补零到三位（001、002、…、099、100…）、按创建顺序递增且唯一（当前最大编号 +1），比较时按数值而非字典序
- **状态机**：`Accepted`（已接受）→ `Superseded`（被新决策取代）或 `Deprecated`（废弃）
  - 新决策取代旧决策时：新 ADR 正文标注 `Supersedes: NNN-xxx`，旧 ADR 状态改为 `Superseded by NNN-xxx`
- **模板**：新建决策必须复制 [TEMPLATE.md](./TEMPLATE.md) 并填充全部章节
- **索引同步**：任何新建或更新都必须同步本文件索引表（一句话描述 ≤ 30 字），禁止只改正文不改索引
- **强制约束**：用户提出新的决策 / 设计 / 改造时，必须调用 `/facai-decision` 技能建档，见 `.agents/rules/coding-rule.md` §11

## 决策索引

| 编号 | 标题 | 状态 | 日期 | 一句话描述 |
|------|------|------|------|-----------|
| 001 | [决策存档机制](./001-decision-archive.md) | Accepted | 2026-08-06 | 以 decisions/ ADR 目录统一归档项目关键决策，经 facai-decision 技能强制更新 |
| 002 | [上下文管理挂点设计](./002-context-management-hooks.md) | Accepted | 2026-08-06 | 上下文三组件挂 Hook 相位，取代一次性组装与散落写入口 |
| 003 | [行为契约治理机制](./003-behavior-contract-governance.md) | Accepted | 2026-08-06 | 契约变更必检查：facai-contract 方法论 + selfcheck 自动修补 |
| 004 | [web-panel 前端自动化管线独立化](./004-web-panel-frontend-pipeline.md) | Accepted | 2026-08-06 | web-panel 延后接入验证门，开发启动时建独立 TS 管线 |
| 005 | [取消轮次预算限制](./005-cancel-turn-budget-limit.md) | Accepted | 2026-08-07 | 轮次上限默认无限制，机制保留，成本上限仍作终止条件 |
| 006 | [批次轮次计数](./006-batch-turn-counting.md) | Accepted | 2026-08-07 | 每次用户输入（含 ask_user 回复）batch+1、turn 归零重计 |
| 007 | [流式输出切换 AG-UI wire 格式](./007-ag-ui-wire-format.md) | Accepted | 2026-08-07 | 流式载荷切换 AG-UI 事件 JSON；Phase 2 范围已明确（4 项纳入/12 项不做） |
| 008 | [Skill 扩展层方案](./008-skill-extension-layer.md) | Superseded by 031 | 2026-08-07 | Skill 开放标准/激活/渐进披露/信任分级（供给来源与所有权由 031 承接） |
| 009 | [MCP 扩展层方案](./009-mcp-extension-layer.md) | Accepted | 2026-08-07 | MCP 对齐 skill 建表 CRUD 管理，首 turn 动态装配工具（传输边界由 041 扩展） |
| 010 | [数据库连接池僵尸连接防护](./010-connection-pool-zombie-guard.md) | Accepted | 2026-08-08 | 三层防护消除远程网络僵尸连接池超时 |
| 011 | [ag-console 排除代码治理与 review 范围](./011-ag-console-governance-exclusion.md) | Accepted | 2026-08-09 | ag-console 不纳入治理，双向改动仅校验 Rust 且分批提交 |
| 012 | [AG-UI 协议合规强制要求](./012-ag-ui-protocol-compliance.md) | Accepted | 2026-08-09 | 事件扩展 MUST 遵循 AG-UI 标准；Phase 2 总纲为唯一范围索引 |
| 013 | [ArtifactSink 产物流拦截器](./013-artifact-sink.md) | Deprecated | 2026-08-09 | 旁路监听 ToolCall，DSL 匹配转译 RAW 产物事件（ADR-028 废弃） |
| 014 | [Gateway Chat 异步调度架构](./014-gateway-chat-async-dispatch.md) | Accepted | 2026-08-09 | PG 队列 + Worker 消费 + Redis SSE 桥接，gateway 与 agent 解耦 |
| 015 | [Gateway 响应雪花 ID 序列化为 String](./015-snowflake-id-string-serialization.md) | Accepted | 2026-08-09 | 响应 DTO 雪花 ID 统一输出 JSON string，根治前端 i64 精度丢失 |
| 016 | [Create 端点 user_id 从 AuthUser 取](./016-user-id-from-auth.md) | Accepted | 2026-08-09 | Create 请求 DTO 删 user_id，handler 统一从 auth 取，杜绝越权伪造 |
| 017 | [项目更名为 FacAI](./017-project-rename-facai.md) | Accepted | 2026-08-10 | MAS/fac-ai-rs 全面更名 FacAI，包名 fac_ai、CLI fac、skill 前缀 facai- |
| 018 | [停止发送 MESSAGES_SNAPSHOT](./018-stop-messages-snapshot.md) | Accepted | 2026-08-12 | 快照实现粗糙数据不符，移除发送逻辑，协议位保留 |
| 019 | [Web Structure 结构提取工具](./019-web-structure-tool.md) | Accepted | 2026-08-13 | 新增 web_structure 结构提取工具，移植 TS 为 Rust |
| 020 | [Web Fetch Markdown 化并删除 Web Search](./020-web-fetch-markdown-drop-web-search.md) | Accepted | 2026-08-13 | 删除 web_search，web_fetch 改 Markdown 压缩限 200k |
| 021 | [重新引入 Web Search（SearXNG 后端）](./021-web-search-searxng-backend.md) | Accepted | 2026-08-13 | 重新引入 web_search，后端接自建 SearXNG 元搜索 |
| 022 | [文件读写工具重命名并限制写入类型](./022-file-tools-rename-write-whitelist.md) | Accepted | 2026-08-13 | read_data/write_data 更名 read_file/write_file，写入限白名单 |
| 023 | [首轮 batch 开始时自动生成对话标题](./023-auto-title-generation.md) | Accepted | 2026-08-13 | 首个 batch 开始时由大模型生成标题并更新 DB，仅触发一次，不写消息/工具表、不发 SSE |
| 024 | [Skill 与 MCP 的 Gateway API 管理](./024-skill-mcp-gateway-api-management.md) | Accepted | 2026-08-13 | Gateway 增加 Skill/MCP 管理 API；Skill 存储迁移至根目录；上传白名单；移除 Git URL |
| 025 | [协作式停止 Run](./025-cooperative-run-stop.md) | Accepted | 2026-08-20 | 协作式停止，覆盖 pending/claimed；对 running 卡死态 stop 兜底强置 stopped |
| 026 | [Chat 发送与订阅拆分](./026-chat-send-subscribe-split.md) | Accepted | 2026-08-16 | POST /chat 纯触发+GET /chat/stream 订阅，断连可重订，流式定位体验增强 |
| 027 | [Finish 终止路径落库与最终回复物化](./027-finish-summary-materialization.md) | Accepted | 2026-08-14 | finish 轮补 checkpoint，summary 物化为 assistant text 消息+三段式事件 |
| 028 | [产物文件传输（一期极简）](./028-artifact-file-transmission.md) | Accepted | 2026-08-16 | 产物经 media 路径访问；write_file 后登记事件+消息+索引（Q1-Q4 定稿） |
| 029 | [MCP Doc Resource Server](./029-mcp-doc-resource-server.md) | Accepted | 2026-08-16 | gateway 接口文档 MCP，openapi 驱动，重启即更新 |
| 030 | [reasoning 内嵌持久化进 assistant 消息](./030-reasoning-embedded-persistence.md) | Accepted | 2026-08-19 | reasoning 内嵌 assistant content 落库，历史可还原 |
| 031 | [用户自定义 Agent 与资源资产模型](./031-agent-resource-asset-model.md) | Accepted | 2026-08-22 | agent定义：owner归属/可见性/绑定表/运行时拷贝；取代008 |
| 032 | [对话启动按会话绑定 Agent](./032-agent-bound-conversation-launch.md) | Accepted | 2026-08-24 | 每对话绑定一次，未绑定维持现状，模型优先级 agent>conversation>全局 |
| 033 | [LLM 资源数据库化（provider/models）](./033-llm-resource-db-provisioning.md) | Accepted | 2026-08-26 | 新增两表存LLM源，api-key非对称加密+读写分置，模型解析收敛DB，is_default兜底 |
| 034 | [产物路径去重与 edit_file 编辑工具](./034-artifact-path-dedup-edit-file.md) | Accepted | 2026-09-02 | 产物按path去重/覆盖+artifact-updated事件+edit_file精准编辑（修订028决策5） |
| 035 | [Skill 捆绑脚本可信执行工具](./035-skill-script-execution-tool.md) | Accepted | 2026-10-27 | 新增 run_skill_script 本机直跑可信脚本，三 MUST 锁边界；.py 与 run_python 共用预装 venv |
| 036 | [Skill 导入改为 zip 异步队列](./036-skill-zip-async-import.md) | Accepted | 2026-09-03 | skill 上传改 zip+PG队列异步，复用 ADR-014，非阻塞 |
| 037 | [产物解耦 write_file 改 workspace walker](./037-artifact-workspace-walker.md) | Accepted | 2026-09-04 | 删 produces_artifact，batch 末 walker 扫描派发产物事件/消息/索引 |
| 038 | [run_script 改按 file_path 执行](./038-run-script-file-path-execution.md) | Accepted | 2026-09-07 | run_script 收 file_path 运行落盘的 .ts/.tsx 脚本，失败可定点修补 |
| 039 | [技能存租户隔离目录](./039-skill-tenant-scoped-storage.md) | Accepted | 2026-09-07 | skill 落盘改 skills/{tenant_id}/{name}，跨租户同名不互踩 |
| 040 | [技能表单直填创建/预览/更新 + allowed-tools](./040-skill-form-create-preview-update.md) | Accepted | 2026-09-08 | 补 create/preview/update 三接口，新增 allowed_tools 白名单列 |
| 041 | [run_python 虚拟环境沙箱工具](./041-run-python-venv-sandbox.md) | Accepted | 2026-10-27 | 新增 run_python 独立工具，uv venv+预装白名单库（10-27 扩容至 13 库） |
| 042 | [MCP 传输健壮性改造](./042-mcp-transport-robustness.md) | Accepted | 2026-09-08 | 多传输+自动探测+工程加固，扩展 ADR-009 决策 3 |
| 043 | [策略清单（白名单/黑名单）集中托管](./043-policy-lists-centralization.md) | Superseded by 056 | 2026-09-09 | 白名单/黑名单集中至 shared/policy/，去重+提示词拼接化 |
| 044 | [拆分写入与产物展示白名单](./044-split-write-vs-display-whitelist.md) | Accepted | 2026-09-10 | 脚本类(ts/tsx/js/py/pyc)可写但不上产物展示 |
| 045 | [工具调用 comment 字段](./045-tool-call-comment-field.md) | Accepted | 2026-09-12 | 工具参数加 comment 说明调用意图（软必填：措辞必填、不进 required、不校验）；豁免三类/MCP同名透传 |
| 046 | [finish summary 拼接最终输出](./046-finish-summary-concatenation.md) | Accepted | 2026-09-12 | Completed.text 恒拼 summary（正文+\n\n+summary，无正文直接summary）；物化仍限无正文兜底 |
| 047 | [Agent 绑定归属门禁改租户维度](./047-agent-binding-tenant-gate.md) | Accepted | 2026-09-12 | 绑定 agent 仅校验 tenant_id，同租户任意用户可绑定（修订 032 决策 1） |
| 048 | [用户消息收到即落盘](./048-user-message-immediate-save.md) | Accepted | 2026-09-12 | POST /chat 与 job 同事务即时保存用户消息，LoopEngine 历史检测幂等跳过 |
| 018 | [停止发送 MESSAGES_SNAPSHOT](./018-stop-messages-snapshot.md) | Superseded by 049 | 2026-08-12 | 旧快照实现质量差停发；049 以事件流重放承接启用 |
| 049 | [运行态订阅补发消息](./049-running-snapshot-on-subscribe.md) | Accepted | 2026-09-12 | running 订阅补发未落盘单 turn delta（弃 MESSAGES_SNAPSHOT；实时链改统一 Redis Stream） |
| 050 | [Worker 进程雪花 ID node 隔离](./050-worker-snowflake-node-isolation.md) | Accepted | 2026-09-12 | Worker 用偏移 node_id 初始化雪花，根治跨进程 ID 碰撞致 chat_messages_pkey 冲突 |
| 051 | [turn 事件流短 TTL 自然过期](./051-turn-stream-ttl-expiry.md) | Accepted | 2026-09-13 | turn 落库不再立即 DEL，改 60s TTL 自然过期，根治实时吞收尾事件（修订 049 清理策略） |
| 052 | [上下文摘要压缩持久化与重建恢复](./052-context-summary-persistence.md) | Accepted | 2026-09-15 | 摘要落库留档，重建从压缩点完整turn分界拉取，根治恢复重复压缩 |
| 053 | [用户文件上传与文件引用消息](./053-user-file-upload-analysis.md) | Accepted | 2026-09-15 | 新增上传接口落盘 uploads/，file 块仅存路径引导 read_file |
| 054 | [read_file 行分页与截断策略补正](./054-read-file-pagination-truncation.md) | Accepted | 2026-09-17 | read_file 增行分页与续读回执，阈值对齐全局配置 |
| 055 | [脚本类工具输出落盘自治与续读指引](./055-script-output-spill-threshold.md) | Accepted | 2026-09-17 | 脚本类工具阈值 10KB→50KB，超限全量落盘 + 首尾各半 + read_file 续读指引 |
| 056 | [策略清单配置化覆盖](./056-policy-config-override.md) | Accepted | 2026-09-22 | 白名单经 config.toml 覆盖重启生效，缺省回退硬编码（取代043） |
| 057 | [租户 key 鉴权通道与开放进程形态](./057-tenant-key-open-channel.md) | Accepted | 2026-09-28 | 新增 /open/v1 通道与 open-gateway 进程，管理员签发租户 key |
| 058 | [外部用户身份与影子账号模型](./058-external-user-identity.md) | Accepted | 2026-09-28 | 外部身份落 sys_users 影子行（kind 区分），映射表支撑归属 |
| 059 | [资源详情作用域与列表对齐](./059-resource-scope-alignment.md) | Accepted | 2026-09-28 | 详情/改/删作用域与列表对齐，闭合越权读写缺口 |
| 060 | [新增 delete_file 删除工具](./060-delete-file-tool.md) | Accepted | 2026-10-27 | 补文件删除能力：目录需 recursive 显式，根目录与 .agents 禁删 |
| 061 | [LLM 调用 usage 计费记录](./061-llm-usage-billing.md) | Accepted | 2026-11-04 | 每轮推理一行 usage 明细，token 与成本关联用户落库 |
| 062 | [AI 交互可观测日志底座](./062-interaction-observability-log.md) | Accepted | 2026-11-10 | 单表按元素记录每轮推理全要素，坐标可追溯不截断 |
| 063 | [模型单价可配置（元/M）与计费拍照](./063-configurable-model-pricing.md) | Accepted | 2026-11-04 | llm_models 配置单价（元/M），cost_cny 唯一计费口径（退役 cost_usd） |
| 064 | [知识库一期（pgvector+解析插件+流水线+门禁）](./064-knowledge-base-phase1.md) | Accepted | 2026-11-18 | pgvector 存储、markdown 解析插件、worker 自动流水线与三层门禁 |
| 065 | [知识库检索质量二期（混合检索+RRF+rerank+验证模块）](./065-kb-retrieval-quality-phase2.md) | Accepted | 2026-11-24 | 向量+关键词双通道 RRF 融合、应用侧中文分词 FTS、可选 rerank provider、命中测试 API、kbval 独立验证模块与数据集评测 |
| 066 | [管理面资源租户隔离](./066-admin-tenant-scope.md) | Accepted | 2026-11-12 | 管理面补租户过滤，TenantAdmin 仅管本租户普通用户（修订059决策4） |
| 067 | [知识库三期（知识图谱抽取+图召回融合）](./067-kb-knowledge-graph-phase3.md) | Accepted | 2026-11-25 | LightRAG 式实体/关系抽取、PG 三表一体化、KG 第三通道参与 RRF、kbval 门禁与数据集验证 |

## 历史决策前身（docs/design/，不迁移）

以下文档是 ADR 机制建立之前的方案决策记录，正文保留原处，仅在此登记链接：

| 文档 | 主题 |
|------|------|
| [master-loop-方案决策.md](../docs/design/master-loop-方案决策.md) | Master Loop 内核与编排层方案 |
| [master-loop-调研对比.md](../docs/design/master-loop-调研对比.md) | Master Loop 五家方案调研对比 |
| [agent-context-management.md](../docs/design/agent-context-management.md) | Agent 上下文管理设计 |
| [方案对比.md](../docs/design/方案对比.md) | 方案对比分析 |
| [origin-idea.md](../docs/design/origin-idea.md) | 原始构想 |
| [skill-扩展层-方案设计.md](../docs/design/skill-扩展层-方案设计.md) | Skill 扩展层方案设计（调研 + 设计，ADR-008 依据） |
| [mcp-扩展层-方案设计.md](../docs/design/mcp-扩展层-方案设计.md) | MCP 扩展层方案设计（调研 + 设计，ADR-009 依据） |
| [web-structure-方案设计.md](../docs/design/web-structure-方案设计.md) | Web Structure 结构提取工具方案设计（调研 + 设计，ADR-019 依据） |

## 如何新增 / 更新决策

1. 用户提出新决策、设计、改造（含架构方向变化、新机制引入、既有约束变更）
2. 调用 `/facai-decision` 技能：判断新建还是修订 → 按模板建档或修订 → 同步本索引
3. 修订既有已接受决策时，必须在「修订记录」中追加条目，不得静默改写
