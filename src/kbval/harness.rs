//! kbval 冒烟与评测共用的临时 kb 治理与内联 ingestion（ADR-065 决策 5）。

use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, Set, Statement};

use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::kb::chunker::{chunk_markdown, ChunkerConfig};
use crate::shared::kb::parser::{ParserRegistry, RawDocument};
use crate::shared::models::base;
use crate::shared::models::kb::kb_document;

/// 临时资源名前缀（识别依据）
pub const TEMP_PREFIX: &str = "kbval-tmp-";

/// kbval 会话：临时 kb + 连接 + 检索服务。
pub struct KbvalSession {
    pub db: DatabaseConnection,
    pub tenant_id: i64,
    pub kb_id: i64,
    pub service: crate::shared::kb::service::KbService,
    kb_cfg: crate::shared::config::loader::KbConfig,
    pub no_vector: bool,
    /// 本会话临时 kb 是否启用 KG（kg-smoke / eval --kg）
    pub kg: bool,
}

/// 建临时 kb（kbval 拥有并清理自己创建的行，hard-delete 治理）。
pub async fn create_temp_kb(
    cfg: &AppConfig,
    label: &str,
    no_vector: bool,
) -> anyhow::Result<KbvalSession> {
    create_temp_kb_opts(cfg, label, no_vector, false).await
}

/// 带 KG 开关的临时 kb（ADR-067 kg-smoke / eval --kg 用）：
/// `kg=true` 要求 `[kb]` kg 模型配置齐全，且临时 kb 行置 `kg_enabled=true`。
pub async fn create_temp_kb_opts(
    cfg: &AppConfig,
    label: &str,
    no_vector: bool,
    kg: bool,
) -> anyhow::Result<KbvalSession> {
    let db = connector::connect(&cfg.database).await?;
    let kb_cfg = cfg
        .kb
        .clone()
        .ok_or_else(|| anyhow::anyhow!("[kb] 配置段缺失：kbval 需要 [kb] 段（embedding/recall-n 等）"))?;

    // tenant：取第一个租户（kbval 为维护命令不做鉴权，只验证检索语义）
    let tenant_id: i64 = sql_scalar(&db, "SELECT id FROM sys_tenants ORDER BY id ASC LIMIT 1")
        .await
        .ok_or_else(|| anyhow::anyhow!("库中无租户（sys_tenants 为空），请先完成初始化"))?;

    let kb_cfg = if kg {
        if crate::shared::kb::kg::from_config(&kb_cfg).is_none() {
            anyhow::bail!(
                "KG 评测需要 [kb] kg-enable=true 且 kg-model / kg-base-url 配置齐全"
            );
        }
        let mut c = kb_cfg.clone();
        c.kg_enable = true;
        c
    } else {
        kb_cfg
    };

    let kb = crate::shared::models::kb::kb::ActiveModel {
        tenant_id: Set(tenant_id),
        name: Set(format!("{TEMP_PREFIX}{label}-{}", base::now_millis())),
        description: Set(Some("kbval 临时知识库（验证后清理）".into())),
        embedding_model_id: Set(None),
        embedding_dim: Set(kb_cfg.embedding_dim as i32),
        kg_enabled: Set(kg),
        ..Default::default()
    };
    let kb_row = crate::shared::db::operator::insert(&db, kb).await?;
    let kb_id = kb_row.id;

    // 私钥按配置透传（临时 kb 不绑定模型库模型，实际走内联 provider）
    let private_key_pem = cfg.llm.as_ref().and_then(|l| l.private_key_pem.clone());
    let service = if no_vector {
        crate::shared::kb::service::build_service_with_stage(
            db.clone(),
            std::sync::Arc::new(crate::shared::kb::retrieval::NullRetrievalStage),
            kb_cfg.clone(),
            private_key_pem,
        )?
    } else {
        let provider = crate::shared::kb::embedding::from_config(&kb_cfg)?;
        crate::shared::kb::service::build_service(
            db.clone(),
            provider,
            kb_cfg.clone(),
            private_key_pem,
        )?
    };

    Ok(KbvalSession {
        db,
        tenant_id,
        kb_id,
        service,
        kb_cfg,
        no_vector,
        kg,
    })
}

impl KbvalSession {
    /// 临时 kb 的 kg_enabled（结构体快照，见 `kg` 字段）。
    fn kb_row_kg_enabled(&self) -> bool {
        self.kg
    }

    /// 清理临时 kb 及其全部文档/chunk/绑定（hard delete）。
    pub async fn cleanup(&self) -> anyhow::Result<()> {
        for sql in [
            "DELETE FROM kb_chunk_entities WHERE kb_id = $1",
            "DELETE FROM kb_entity_relations WHERE kb_id = $1",
            "DELETE FROM kb_entities WHERE kb_id = $1",
            "DELETE FROM kb_chunks WHERE kb_id = $1",
            "DELETE FROM kb_documents WHERE kb_id = $1",
            "DELETE FROM agent_kb_bindings WHERE kb_id = $1",
            "DELETE FROM kb WHERE id = $1",
        ] {
            self.db
                .execute_raw(Statement::from_sql_and_values(
                    self.db.get_database_backend(),
                    sql,
                    [self.kb_id.into()],
                ))
                .await?;
        }
        Ok(())
    }

    /// 内联 ingestion 一篇文档（与 worker 状态机同源的存储动作：
    /// 解析 → 切片 → insert_chunks（含 tokens）→ embed（可选）→ 置 ready）。
    pub async fn ingest_markdown(&self, title: &str, content: &str) -> anyhow::Result<()> {
        let db = &self.db;
        let doc = crate::shared::db::operator::insert(
            db,
            kb_document::ActiveModel {
                tenant_id: Set(self.tenant_id),
                kb_id: Set(self.kb_id),
                title: Set(title.to_string()),
                content: Set(content.to_string()),
                status: Set(kb_document::status::PARSING.to_string()),
                stale: Set(false),
                chunk_count: Set(0),
                ..Default::default()
            },
        )
        .await?;

        let registry = ParserRegistry::with_defaults();
        let md = registry
            .parse(RawDocument {
                file_name: format!("{title}.md"),
                content: content.to_string(),
            })
            .await?;
        let chunks = chunk_markdown(&md, &ChunkerConfig::default());
        crate::shared::kb::pipeline::insert_chunks(
            db,
            self.tenant_id,
            self.kb_id,
            doc.id,
            &chunks,
        )
        .await?;

        if !self.no_vector {
            // 临时 kb 未绑定模型库模型 → 内联 provider（与 worker 同口径）
            let provider = crate::shared::kb::embedding::from_config(&self.kb_cfg)?;
            crate::shared::kb::pipeline::embed_chunks(
                db,
                provider.clone(),
                self.kb_cfg.embedding_dim as i32,
                doc.id,
                &chunks,
            )
            .await?;
            // KG 抽取（kg 临时 kb：文档置 ready 前内联抽取，与 worker 增强段同源）
            if self.kb_row_kg_enabled() {
                if let Some(extractor) = crate::shared::kb::kg::from_config(&self.kb_cfg) {
                    crate::shared::kb::pipeline::extract_kg(
                        db,
                        &extractor,
                        provider,
                        &self.kb_cfg,
                        self.tenant_id,
                        self.kb_id,
                        doc.id,
                        &chunks,
                    )
                    .await?;
                }
            }
        }

        // 置 ready（worker 状态机终态同口径；chunk_count 与模型字段为管理信息，冒烟不依赖）
        kb_document::Entity::update_many()
            .col_expr(
                kb_document::Column::Status,
                sea_orm::sea_query::Expr::value(kb_document::status::READY),
            )
            .col_expr(
                kb_document::Column::ChunkCount,
                sea_orm::sea_query::Expr::value(chunks.len() as i32),
            )
            .filter(kb_document::Column::Id.eq(doc.id))
            .exec(&self.db)
            .await?;
        Ok(())
    }
}

/// 取单值查询首列（无行 → None）。
async fn sql_scalar(db: &DatabaseConnection, sql: &str) -> Option<i64> {
    let row = db
        .query_one_raw(Statement::from_string(db.get_database_backend(), sql.to_string()))
        .await
        .ok()??;
    row.try_get_by_index::<i64>(0).ok()
}
