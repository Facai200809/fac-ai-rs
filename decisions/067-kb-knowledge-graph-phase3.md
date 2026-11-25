# ADR-067：知识库三期（知识图谱抽取 + 图召回融合）

> **状态**：Accepted
> **日期**：2026-11-25
> **关联决策**：ADR-064（一期，本决策为其"三期 KG"路线落地）、ADR-065（二期混合检索，KG 通道挂接其 RRF 融合）；调研输入 `docs/research/知识库构建技术调研报告.md`（一期）、`docs/research/知识库知识图谱三期调研.md`（本次）

---

## 背景与问题

- 一期交付 pgvector 向量检索 + worker 流水线 + 门禁；二期交付混合检索（向量 + 关键词 FTS）→ RRF → 可选 rerank + kbval 验证模块。两期均通过验收。
- 剩余短板：**跨文档关联、全局性/多跳问题**（"A 和 B 是什么关系""围绕 X 的体系有哪些"）召回差——文本相似度低的关联 chunk 无法被向量/关键词通道召回。
- 一期调研已预留三期占位：`KgExtractor` trait（`shared/kb/kg.rs`）、抽取器/存储/检索三个扩展点。三期按 LightRAG 式轻量路线落地（二次调研结论），约束不变：PG 一体化（不装扩展、不引入 Neo4j）、LLM 走平台模型库（OpenAI 兼容端点）、质量改动必须可度量（kbval）。

## 决策

1. **LightRAG 式轻量 KG，不走 GraphRAG**：每 chunk 一次 LLM 抽取实体（规范名 + 类型 + 描述）与实体间关系（类型 + 描述 + 全局主题关键词）；不做社区发现与社区摘要（成本高一个量级，收益场景不匹配，见二次调研 §2）。
2. **PG 一体化图存储（三张新表）**：`kb_entities`（规范名/类型/描述/向量/来源，唯一约束 kb_id+name_norm）、`kb_entity_relations`（src/dst/类型/描述/global_keywords/weight/来源，唯一约束 kb_id+src+dst+type）、`kb_chunk_entities`（chunk↔entity 映射，source_id 语义）。一跳邻接用自连接，不引入 Apache AGE、不用递归 CTE。
3. **实体归一三层递进**：① prompt 要求规范名 + 全称/别名，写入前 trim/全半角归一 + 唯一约束 ON CONFLICT 合并（累加来源与 weight，描述择长）——必做；② 实体向量（名+类型，复用 kb 绑定 embedding）写入时同类型 cosine>0.9 合并——必做（复用 pgvector）；③ gleaning 可配参数缺省 0。
4. **KG 作为混合检索第三通道参与 RRF**：查询期一次 LLM 关键词提取（local 实体词 + global 主题词）→ 实体/关系向量匹配 → 一跳邻接 → 映射表回链 chunk → 以独立通道进 RRF（k=60 同口径，RRF 单元仍是 chunk）。`SearchHit` 增 `kg_score`；`KgRetrievalStage` 挂接 `KbService::hybrid_search_kb`。**通道缺省关闭**（`[kb] kg-enable = false`），与 rerank 同策略，开启由 kbval 评测数据支撑。
5. **KG 抽取是增强不是依赖（降级零差异）**：抽取挂在 worker 流水线 embedding 之后，失败不阻塞文档 ready；仅重试计数与 warn。查询期关键词提取失败 / 图表为空 / 通道报错 → 自动退回二期双通道行为，检索永不因 KG 失败而失败。
6. **抽取成本控制**：kb 级开关 `kg_enabled`（缺省关，按需建图）；抽取模型走平台模型库 chat 端点（选便宜小模型）；按 chunk 内容 hash 缓存抽取结果（重跑不重复付费）；防实体爆炸（max_tokens 限制 + prompt 声明忽略参考文献）与输出循环（超时 + 单次重试后跳过）。
7. **验证闭环（kbval 扩展）**：`fac kbval kg-smoke`（临时 kb → 内联 ingestion + KG 抽取 → 图表断言 → KG 通道命中断言 → 清理）；`fac kbval eval` 增 `--kg` 开关，同一数据集对比开/关 KG 通道的 Recall@K / MRR@K / nDCG@K。开源数据集（HotpotQA 等多跳检索集）经下载脚本转换评测，**评测产生的下载原始数据与临时 kb 属测试数据，验证完成即清理，不入库不入仓**。
8. **配置与契约同步**：`KbConfig` 增 kg 段（enable/模型/base-url/api-key/max-gleaning）；`spec/`（database / api / migration / agent 段）同步。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| LightRAG 式轻量 KG + RRF 第三通道 | 每 chunk 一次抽取、查询期一次关键词调用，PG 普通表即可 | 全库级综述弱于 GraphRAG | 采纳 |
| GraphRAG（社区发现 + 摘要 map-reduce） | 全库 sensemaking 最强 | 索引/查询成本高一个量级，增量需重算社区 | 放弃 |
| Apache AGE / Neo4j 独立图库 | 原生图查询 | 部署面扩大，违背 PG 一体化约束 | 放弃 |
| KG 通道直接替换融合排序（LightRAG 原生式） | 图分数主导 | 破坏二期已验收融合语义，风险高 | 放弃 |

## 理由

1. 二次调研实证：LightRAG 对 NaiveRAG 在全局/多跳问题上 win-rate 显著（Legal 84.8% vs 15.2%），但对局部事实问题收益有限——第三通道参与 RRF 保留二通道全部能力，KG 只做增量。
2. RRF 对通道数量与分数尺度不敏感，第三通道零调参接入；重复命中跨通道叠加恰是"多通道确认"正向信号。
3. PG 普通表 + 一跳自连接覆盖本场景全部图查询需求；两跳以上遍历已在调研中定界为噪声失控红线，不做。
4. 通道缺省关闭 + kbval 门禁：KG 在小语料/事实型查询下接近噪声，是否开启必须是数据决策而非默认行为。

## 正面后果

- 跨文档关联、实体关系型、综述型查询召回显著改善；"文本不相似但实体关联强"的 chunk 从此可召回。
- 三张表 + 一个通道的轻量增量，未动一二期任何已验收语义；关闭即完全回退。
- 抽取缓存与增量抽取使重建/换模型不重复付费。

## 负面后果与缓解

- 每 chunk 一次抽取 LLM 调用（开启 kb 的 ingestion 成本上升）：kb 级开关按需建图；小模型；hash 缓存。
- 实体噪声（抽取模型弱时变体多、关系无信息量）：名称归一 + 向量相似合并必做；噪声率高先换模型调 prompt 而非上通道。
- 查询期多一次关键词提取 LLM 调用（延迟 +~1s）：关键词提取用小模型；失败即降级双通道。
- 三张新表的存储与维护成本：图规模 ≤ O(chunk 数 × 实体数)，映射表级联清理随文档软删走。

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-11-25 | 初次建档：三期 KG 方案（LightRAG 式抽取、PG 三表一体化、KG 第三通道 RRF 融合、kbval 门禁与数据集验证） |
