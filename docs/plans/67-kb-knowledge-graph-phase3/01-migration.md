# 01 迁移：KG 三表

新迁移 `src/migration/m20261125_000001_kb_kg.rs`（登记进 `lib.rs`/`box` 列表，见 migration-contract）。

```sql
-- 实体表
CREATE TABLE kb_entities (
  id BIGINT PRIMARY KEY,            -- 雪花 id（应用侧生成，与既有表一致）
  tenant_id BIGINT NOT NULL,
  kb_id BIGINT NOT NULL,
  name TEXT NOT NULL,               -- 规范名（归一后）
  name_norm TEXT NOT NULL,          -- lower/全半角归一键
  entity_type TEXT NOT NULL DEFAULT '',
  description TEXT NOT NULL DEFAULT '',
  aliases TEXT[] NOT NULL DEFAULT '{}',
  embedding vector(1024),           -- 名+类型向量，与一期主维度列一致
  embedding_2048 vector(2048),      -- 二期维度扩展同款双列
  embedding_model TEXT NOT NULL DEFAULT '',
  weight INT NOT NULL DEFAULT 1,    -- 抽到次数
  created_at/updated_at BIGINT,     -- base 约定
  deleted_at BIGINT
);
CREATE UNIQUE INDEX uq_kb_entities_norm ON kb_entities (kb_id, tenant_id, name_norm) WHERE deleted_at IS NULL;
-- HNSW：表达式索引（2048 用 halfvec 表达式，同 m20261120 先例）
CREATE INDEX idx_kb_entities_hnsw ON kb_entities USING hnsw (embedding vector_cosine_ops);
CREATE INDEX idx_kb_entities_hnsw_2048 ON kb_entities USING hnsw ((embedding_2048::halfvec(2048)) halfvec_cosine_ops);
CREATE INDEX idx_kb_entities_kb ON kb_entities (kb_id, tenant_id);

-- 关系表
CREATE TABLE kb_entity_relations (
  id BIGINT PRIMARY KEY,
  tenant_id BIGINT NOT NULL, kb_id BIGINT NOT NULL,
  src_entity_id BIGINT NOT NULL, dst_entity_id BIGINT NOT NULL,
  relation_type TEXT NOT NULL DEFAULT '',
  description TEXT NOT NULL DEFAULT '',
  keywords TEXT[] NOT NULL DEFAULT '{}',   -- global keywords（high-level 载体）
  weight INT NOT NULL DEFAULT 1,
  created_at/updated_at BIGINT, deleted_at BIGINT
);
CREATE UNIQUE INDEX uq_kb_rel ON kb_entity_relations (kb_id, tenant_id, src_entity_id, dst_entity_id, relation_type) WHERE deleted_at IS NULL;
CREATE INDEX idx_kb_rel_src ON kb_entity_relations (kb_id, src_entity_id);
CREATE INDEX idx_kb_rel_dst ON kb_entity_relations (kb_id, dst_entity_id);

-- chunk ↔ entity 映射（source_id 语义；独立表便于级联清理与反查）
CREATE TABLE kb_chunk_entities (
  id BIGINT PRIMARY KEY,
  tenant_id BIGINT NOT NULL, kb_id BIGINT NOT NULL,
  chunk_id BIGINT NOT NULL, entity_id BIGINT NOT NULL,
  created_at BIGINT, deleted_at BIGINT
);
CREATE UNIQUE INDEX uq_kb_chunk_entity ON kb_chunk_entities (chunk_id, entity_id) WHERE deleted_at IS NULL;
CREATE INDEX idx_kb_chunk_entity_entity ON kb_chunk_entities (kb_id, entity_id);

-- kb 表加 kg_enabled BOOLEAN NOT NULL DEFAULT false（kb 级建图开关，ADR-067 决策 6）
ALTER TABLE kb ADD COLUMN kg_enabled BOOLEAN NOT NULL DEFAULT false;
```

注意：向量列维度与 kb_chunks 同口径（1024/2048 双列 + halfvec 表达式索引，先例 m20261120_000001）；`vector` 类型依赖 pgvector 扩展（一期已 CREATE EXTENSION，迁移不重复装，如需 `CREATE EXTENSION IF NOT EXISTS vector` 保守带上）。down：drop 三表 + `kb.kg_enabled` 列。
