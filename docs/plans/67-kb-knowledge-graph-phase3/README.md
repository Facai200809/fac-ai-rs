# 知识库三期：知识图谱抽取 + 图召回融合（ADR-067）实现计划

输入：ADR-067、调研 `docs/research/知识库知识图谱三期调研.md`。
原则：KG 通道纯增强（关闭/失败即与二期行为零差异）；不装 PG 扩展；LLM 走 OpenAI 兼容 chat 端点；测试归口 `src/test/`。

## 步骤文件

1. [01-migration.md](./01-migration.md) — 三张新表 + 索引（`kb_entities` / `kb_entity_relations` / `kb_chunk_entities`）
2. [02-models-kg.md](./02-models-kg.md) — sea-orm entity + `kb.kg_enabled` 列 + `KbConfig` kg 配置段
3. [03-kg-extract.md](./03-kg-extract.md) — `shared/kb/kg.rs` 实现：LlmKgExtractor（chat 端点 JSON 抽取）、实体归一/向量合并、图写入（`kg_store`）、抽取缓存（chunk 内容 hash）
4. [04-kg-retrieval.md](./04-kg-retrieval.md) — `KgRetrievalStage`（关键词提取 LLM + 实体/关系向量匹配 + 一跳邻接回链 chunk）挂接 `hybrid_search_kb`，`kg_score` 明细
5. [05-worker-pipeline.md](./05-worker-pipeline.md) — worker embedding 后 KG 抽取段（失败不阻塞 ready）；hit-test 透出 kg_score
6. [06-kbval-tests.md](./06-kbval-tests.md) — `fac kbval kg-smoke`、eval `--kg` 对比、单测/契约同步

## 接口要点（跨步骤契约）

- `struct KgExtractResult { entities: Vec<KgEntity>, relations: Vec<KgRelation> }`，`KgEntity { name, aliases, entity_type, description }`，`KgRelation { src_name, dst_name, relation_type, description, keywords }`。
- `trait KgExtractor`（既有占位升级）：`async fn extract(&self, chunks: &[Chunk]) -> Result<Vec<(usize, KgExtractResult)>>`（返回 chunk seq 对齐）。
- `trait KgQueryRewriter`：`async fn keywords(&self, query: &str) -> Result<KgQueryKeywords { local: Vec<String>, global: Vec<String> }>`。
- 图写入统一入口 `shared::kb::kg_store::apply_extract(db, provider, tenant_id, kb_id, document_id, results)`：归一 → ON CONFLICT 合并 → 向量回填 → 映射表 upsert。
- 检索通道：`KgRetrievalStage::search` 返回 `Vec<SearchHit>`（score = 命中实体相似度序位，回链 chunk 去重按 best rank 排序），`kg_score` 字段填充。
- 配置（`[kb]`，全部缺省关闭）：`kg-enable=false`、`kg-model`、`kg-base-url`、`kg-api-key`、`kg-max-gleaning=0`、`kg-similarity-threshold=0.9`。

## 行为契约（spec 同步清单）

- `spec/database-contract.md`：三张新表、唯一约束、索引、`kb.kg_enabled`。
- `spec/api-contract.md`：hit-test 响应增 `kg_score`；无新端点（KG 管理面能力随 hit-test 透出）。
- `spec/agent-contract.md`：`kb_search` 工具签名不变（三期承诺），仅命中内容/分数变化。
- `spec/migration-contract.md`：新增迁移登记。
