# 03 KG 抽取与图写入（shared/kb/kg.rs + kg.rs 扩展）

## `shared/kb/kg.rs`（占位 trait 升级）

```rust
pub struct KgEntity { name, aliases: Vec<String>, entity_type, description }
pub struct KgRelation { src_name, dst_name, relation_type, description, keywords: Vec<String> }
pub struct KgExtractResult { entities: Vec<KgEntity>, relations: Vec<KgRelation> }

#[async_trait]
pub trait KgExtractor: Send + Sync {
    /// chunks 逐个抽取，返回 (chunk.seq, result) 对齐
    async fn extract(&self, chunks: &[Chunk]) -> Result<Vec<(i32, KgExtractResult)>>;
    fn model(&self) -> &str;
}

pub trait KgQueryRewriter: Send + Sync {
    async fn keywords(&self, query: &str) -> Result<KgQueryKeywords>; // { local, global }
}
```

### `LlmKgClient`（OpenAI 兼容 /chat/completions 最小客户端，reqwest，同 embedding.rs 风格）

- 抽取 prompt（中文，固定 JSON 输出）：

```
你是知识图谱构建专家。从以下文本抽取实体与实体间关系。
要求：实体给规范名（优先全称，附 aliases 别名）；entity_type ∈ 人物/组织/地点/时间/产品/概念/技术/其他；
关系描述与 keywords 用中文短语；参考文献/引用列表忽略；无实体则返回空数组。
只输出 JSON：{"entities":[{"name","aliases":[],"entity_type","description"}],
"relations":[{"src_name","dst_name","relation_type","description","keywords":[]}]}
```

- 可选 gleaning（`kg_max_gleaning` 轮）：追问"还有遗漏的实体/关系吗"，结果合并去重。
- JSON 解析容错：剥 ```json 围栏；解析失败重试 1 次（温度 0）；仍失败 → Err（调用方降级）。
- 关键词提取 prompt：输入 query，输出 `{"local":[...],"global":[...]}`；失败降级 = Err。

### 抽取缓存

`kb_chunks` 增列迁移不单开：03 步说明——抽取结果 hash 记录在实体/关系写入时以 `source_hash` 方式比较成本过高，**简化决策**：chunk 级缓存用 `kb_chunk_entities` 反查——抽取前查 `kb_chunk_entities WHERE chunk_id=?` 非空则跳过（该 chunk 已建图）；换模型重建走"软删映射 + 重抽"入口（文档级 kg rebuild，同 stale 形态）。

## `shared/kb/kg_store.rs`（图写入，纯存储）

```rust
pub async fn apply_extract(db, provider: Arc<dyn EmbeddingProvider>, dim_col: &str,
    tenant_id, kb_id, document_id, results: &[(i32, KgExtractResult)]) -> Result<usize>
```

流程：
1. chunk_id 按 (document_id, seq) 反查。
2. 对每个实体：name 归一（trim + to_lowercase + 全角→半角）→ `SELECT ... WHERE kb_id AND name_norm` 或 cosine>0.9 同类型最近邻（provider.embed([name+" "+type])，一次批量）→ 命中合并（weight+=1，aliases 并集，description 择长）→ 未命中插入新实体 + 向量回填（UPDATE {dim_col}）。
3. 关系：src/dst 按归一名映射实体 id，ON CONFLICT (kb_id,src,dst,type) 合并（weight+1，keywords 并集）。
4. `kb_chunk_entities` ON CONFLICT DO NOTHING upsert。
5. 返回写入实体数（日志/指标用）。

## `shared/kb/pipeline.rs` 增抽取段入口

```rust
pub async fn extract_kg(db, cfg: &KbConfig, extractor: &dyn KgExtractor, provider, kb_row, doc_id, chunks) -> Result<()>
```

（worker 与 kbval 共用；失败 Err 上抛，worker 决策不阻塞 ready。）
