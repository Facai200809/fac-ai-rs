//! 知识库 Entity（ADR-064，一期）。
//!
//! 四张表：`kb`（知识库）、`kb_documents`（文档 + ingestion 状态机）、
//! `kb_chunks`（切片 + pgvector 向量列）、`agent_kb_bindings`（agent↔KB 关联，
//! 三层门禁的白名单事实源）。
//!
//! 向量列说明：`kb_chunks.embedding` 为 pgvector `vector(1024)`，另有
//! `embedding_2048 vector(2048)`（ADR-064 修订 2026-11-20 支持智谱 Embedding-3 等
//! 2048 维模型）；pgvector HNSW 要求固定维度，写入/检索按 `kb.embedding_dim` 选列
//!（`shared::kb::embedding::dim_column`），换维度需新增迁移列定义并重建索引。
//! HNSW 索引在 migration 中以 raw SQL 创建；向量检索统一走 raw SQL
//!（检索 SQL 恒带 kb_id 白名单 + tenant_id 过滤，见 shared::kb::retrieval）。

pub mod kb {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("kb", {
        /// 知识库名称（租户内展示名）
        name: String,
        /// 描述（可选）
        description: Option<String>,
        /// FK 语义 → llm_models.id（embedding 模型统一纳管，ADR-064 修订）；
        /// NULL = 回退 `[kb]` 配置段内联 provider（本地端点场景）
        embedding_model_id: Option<i64>,
        /// 向量维度（一期支持 1024 / 2048；绑定模型库模型时取模型标注维度，
        /// 未绑定时取 `[kb].embedding-dim`；决定 kb_chunks 向量写入/检索列）
        embedding_dim: i32,
        /// KG 建图开关（ADR-067 决策 6，缺省 false：worker 不抽取、检索不含 KG 通道）
        kg_enabled: bool,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}

pub mod kb_document {
    use crate::shared::models::base::entity_base_with_tenant;

    /// 文档 ingestion 状态机（ADR-064 决策 5）：
    /// uploaded → parsing → chunking → embedding → ready / failed（可重试）。
    pub mod status {
        pub const UPLOADED: &str = "uploaded";
        pub const PARSING: &str = "parsing";
        pub const CHUNKING: &str = "chunking";
        pub const EMBEDDING: &str = "embedding";
        pub const READY: &str = "ready";
        pub const FAILED: &str = "failed";
    }

    entity_base_with_tenant!("kb_documents", {
        /// FK → kb.id
        kb_id: i64,
        /// 文档标题（前端展示 + 引用溯源）
        title: String,
        /// 原始 markdown 内容（一期上传即入库；二期其他格式解析后仍以 markdown 中间格式入此列）
        content: String,
        /// ingestion 状态（见 status 常量）
        status: String,
        /// 失败原因（failed 时）
        error: Option<String>,
        /// 实际使用的 embedding 模型名（ready 时回填）
        embedding_model: Option<String>,
        /// 实际向量维度（ready 时回填）
        embedding_dim: Option<i32>,
        /// chunk 数量
        chunk_count: i32,
        /// embedding 模型变更 → 待重建标记（worker 复用 chunk 补跑 embedding 段）
        stale: bool,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}

pub mod kb_chunk {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("kb_chunks", {
        /// FK → kb.id（存储层隔离过滤列，恒出现在检索 WHERE 中）
        kb_id: i64,
        /// FK → kb_documents.id
        document_id: i64,
        /// 文档内序号（从 0 递增）
        seq: i32,
        /// chunk 原文
        content: String,
        /// 标题层级路径（text[]，切片器产出，引用溯源展示用）
        heading_path: Vec<String>,
        /// 在规范化文本中的字符区间起点（引用溯源）
        char_start: i32,
        /// 在规范化文本中的字符区间终点
        char_end: i32,
        /// 向量（pgvector vector(1024)，cosine 距离检索；None = 尚未向量化）
        #[sea_orm(column_type = "Vector(None)")]
        embedding: Option<pgvector::Vector>,
        /// FTS tokens（空格分隔，ADR-065：应用侧分词，与 tokenizer::tokenize_for_fts 同口径；
        /// content_tsv 生成列由 PG 维护，不入 Entity）
        content_tokens: String,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}

pub mod kb_entity {
    use crate::shared::models::base::entity_base_with_tenant;

    // KG 实体（ADR-067）：跨 chunk 抽取 + 归一合并（name_norm 唯一约束 +
    // 向量相似合并），向量列为名+类型 embedding（与 kb_chunks 同维度双列口径）。
    entity_base_with_tenant!("kb_entities", {
        /// FK → kb.id
        kb_id: i64,
        /// 规范名（prompt 要求全称优先）
        name: String,
        /// 归一键（trim + 小写 + 全角→半角），部分唯一索引 (kb_id, tenant_id, name_norm)
        name_norm: String,
        /// 实体类型（人物/组织/地点/时间/产品/概念/技术/其他）
        entity_type: String,
        /// 描述（合并时择长保留）
        description: String,
        /// 别名列表（text[]）
        aliases: Vec<String>,
        /// 名+类型向量（vector(1024)，HNSW cosine）
        #[sea_orm(column_type = "Vector(None)")]
        embedding: Option<pgvector::Vector>,
        /// 名+类型向量（vector(2048)，halfvec 表达式索引）
        #[sea_orm(column_type = "Vector(None)")]
        embedding_2048: Option<pgvector::Vector>,
        /// 产出向量的 embedding 模型名（换模型 → stale 重建同 kb_chunks 口径）
        embedding_model: String,
        /// 抽到次数（合并时累加）
        weight: i32,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}

pub mod kb_entity_relation {
    use crate::shared::models::base::entity_base_with_tenant;

    // KG 关系（ADR-067）：src/dst 实体对 + 类型唯一；keywords 为 global 主题关键词
    //（high-level 检索载体），weight 为同对重复抽到次数。
    entity_base_with_tenant!("kb_entity_relations", {
        /// FK → kb.id
        kb_id: i64,
        /// FK → kb_entities.id（源实体）
        src_entity_id: i64,
        /// FK → kb_entities.id（目标实体）
        dst_entity_id: i64,
        /// 关系类型（中文短语）
        relation_type: String,
        /// 关系描述（中文短语）
        description: String,
        /// global keywords（text[]）
        keywords: Vec<String>,
        /// 抽到次数（合并时累加）
        weight: i32,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}

pub mod kb_chunk_entity {
    use crate::shared::models::base::entity_base_with_tenant;

    // chunk↔entity 映射（ADR-067，LightRAG source_id 语义）：检索命中实体后
    // 经本表回链原文 chunk；(chunk_id, entity_id) 部分唯一。
    entity_base_with_tenant!("kb_chunk_entities", {
        /// FK → kb.id
        kb_id: i64,
        /// FK → kb_chunks.id
        chunk_id: i64,
        /// FK → kb_entities.id
        entity_id: i64,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}

pub mod agent_kb_binding {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_kb_bindings", {
        /// FK → agent 定义表 id（agent_def）
        agent_id: i64,
        /// FK → kb.id
        kb_id: i64,
        /// 启用开关（false = 关联保留但不进白名单，门禁第 1/2 层均排除）
        enabled: bool,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
}
