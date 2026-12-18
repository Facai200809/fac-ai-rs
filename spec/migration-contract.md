# 数据迁移行为契约

> 定义 MAS 系统数据库 schema 迁移的全部行为保证。
> 实现在 `src/migration/`，基于 sea-orm-migration 2.0 框架。

---

## 1. 迁移框架

### 技术栈

- **sea-orm-migration 2.0**：提供版本化迁移、历史追踪、幂等执行。
- **PostgreSQL**：目标数据库。

### 执行入口

```bash
cargo run -- migration
```

- 执行 `Migrator::up(&db, None)`，应用所有未执行的迁移。
- 迁移历史记录在 `_seaql_migrations` 表中，框架自动管理。

---

## 2. 幂等性保证

- 迁移 **MUST** 是幂等的：重复执行 `cargo run -- migration` **MUST NOT** 重复应用已完成的迁移。
- 框架通过 `_seaql_migrations` 表记录已应用的迁移版本，每次执行只应用新增迁移。
- 无新增迁移时，执行 **MUST** 立即返回成功（no-op）。

---

## 3. 迁移版本管理

### 命名规范

```
m{YYYYMMDD}_{6位序号}_{描述}.rs
```

- `YYYYMMDD`：创建日期
- `6位序号`：000001 开始，按顺序递增
- `描述`：下划线分隔的英文短语

示例：`m20260801_000001_initial.rs`

### 执行顺序

- 迁移 **MUST** 按 `Migrator::migrations()` 中的声明顺序执行。
- 新增迁移 **MUST** 追加到列表末尾，**MUST NOT** 插入到已有迁移之间。

---

## 4. 当前迁移清单

| 版本 | 文件 | 内容 |
|------|------|------|
| m20260801_000001 | `m20260801_000001_initial.rs` | 初始建表：11 张表 + 18 条索引 |
| m20260801_000002 | `m20260801_000002_add_user_email_phone.rs` | 增量：`sys_users` 添加 `email` / `phone` 字段 |
| m20260801_000003 | `m20260801_000003_message_content_to_jsonb.rs` | 增量：`chat_messages.content` VARCHAR → JSONB |
| m20260804_000001 | `m20260804_000001_agent_runtime_tables.rs` | 增量：agent 运行时表结构（conversation +5 字段、message +turn、agent_tool_executions 新建、memory 三层语义分层字段） |
| m20260806_000001 | `m20260806_000001_run_snapshots.rs` | 增量：`agent_run_snapshots` 建表（事务性 checkpoint 落盘点）+ 索引 |
| m20260806_000002 | `m20260806_000002_resume_decisions.rs` | 增量：`agent_resume_decisions` 建表（挂起恢复决策）+ 索引 |
| m20260807_000001 | `m20260807_000001_unlimited_turns_default.rs` | 增量：`chat_conversations.max_turns` 列默认值 50 → 0（ADR-005 默认无限制） |
| m20260807_000002 | `m20260807_000002_batch_turn_counting.rs` | 增量：batch 轮次计数（ADR-006）——三表加 batch 列、快照加 total_turns、工具审计复合索引调整 |
| m20260807_000003 | `m20260807_000003_agent_skills.rs` | 增量：`agent_skills` 建表（多租户技能元数据，plan 08 / ADR-008）+ 2 条索引（含部分唯一索引） |
| m20260807_000004 | `m20260807_000004_agent_mcp_servers.rs` | 增量：`agent_mcp_servers` 建表（MCP server 元数据，ADR-009）+ 2 条索引（含部分唯一索引） |

| m20260809_000001 | `m20260809_000001_agent_artifact_rules.rs` | 增量：`agent_artifact_rules` 建表（ArtifactSink DSL 规则，plan 10 / ADR-013）+ 1 条索引（tenant_id + enabled 复合索引） |
| m20260809_000002 | `m20260809_000002_agent_run_jobs.rs` | 增量：`agent_run_jobs` 建表（Gateway chat 端点 PG 队列）+ 2 条索引（status + created_at 复合、conversation_id） |
| m20260816_000001 | `m20260816_000001_artifact_paths.rs` | 增量：`chat_conversations` 新增 `artifact_paths text[]` 列（`NOT NULL DEFAULT '{}'::text[]`，会话级产物路径索引，ADR-028 决策 2）+ 无新索引 |

| m20260822_000001 | `m20260822_000001_agent_definitions.rs` | 增量：agent 定义模型落库（ADR-031 / plan 22 步骤 1）——建 `agent_defs` / `agent_skill_bindings` / `agent_mcp_bindings` 三表（各含 owner_user_id 与可见性/绑定字段 + 2 条索引；agent_defs 含部分唯一索引 uk_agent_defs_name）；`agent_skills` / `agent_mcp_servers` 各新增 `owner_user_id`（默认 0）+ `visibility`（默认 'tenant'）列；`chat_conversations` 新增可空 `agent_id` 列 + 1 条索引 |

| m20260822_000002 | `m20260822_000002_mcp_tools_jsonb.rs` | 增量：`agent_mcp_servers` 新增 `tools` JSONB 列（create / inspect 握手拉取的工具清单缓存，可空）+ 无新索引 |

| m20260826_000001 | `m20260826_000001_llm_resources.rs` | 增量（ADR-033）：建 `llm_providers`（平台级，含 `api_key_ciphertext` 密文列，绝不落明文）与 `llm_models`（平台级，含 `provider_id → llm_providers.id` 外键 `fk_llm_models_provider` + `is_default` 布尔默认 false）两表；`agent_defs` / `chat_conversations` 各将字符串 `model` 列改型为可空 `model_id`（bigint，存量值直接丢弃不回填）+ 无新索引 |
| m20260826_000002 | `m20260826_000002_artifacts_jsonb.rs` | 增量：`chat_conversations.artifact_paths text[]` → `artifacts jsonb`（数组元素 `{path, suffix, size}`，对齐 artifact 事件字段，ADR-028 决策 5 修订；历史字符串迁移为 `{path, suffix(由扩展名推导), size:""}`）+ 无新索引 |

| m20260903_000001 | `m20260903_000001_skill_import_jobs.rs` | 增量：技能导入异步队列（ADR 决策），建 `skill_import_jobs` 表（含固定四字段 + `user_id` / `status` / `filename` / `staging_zip_path` / `description` / `skill_name` / `file_count` / `error_message` / `claimed_at` / `completed_at`，承接 zip 压缩包异步解压校验、落库 `agent_skills`）+ 1 条复合索引 `idx_skill_import_jobs_status`（`status` + `created_at`，队列领取最早 pending） |
| m20260908_000001 | `m20260908_000001_agent_skills_allowed_tools.rs` | 增量：`agent_skills` 新增 `allowed_tools` JSONB 列（可空，激活期间允许使用的工具白名单字符串数组，`NULL` = 未声明按默认策略；前端表单 create / preview / update 维护，ADR-040）+ 无新索引 |

| m20260915_000001 | `m20260915_000001_chat_compaction_summaries.rs` | 增量：上下文摘要压缩持久化（ADR-052），建 `chat_compaction_summaries` 表（含固定四字段 + `conversation_id` / `batch`（压缩点批次）/ `turn`（压缩点轮次）/ `summary`（摘要文本，LLM 压缩产物））+ 1 条会话维度索引 `idx_compaction_summaries_conv`（`conversation_id`）+ 1 条复合唯一索引 `uq_compaction_summaries_conv_turn`（`conversation_id` + `batch` + `turn`，压缩点幂等防重） |

| m20260928_000001 | `m20260928_000001_external_user_identities.rs` | 增量：外部用户身份（ADR-058 决策 2 / 4）—— ① `sys_users` 增 `kind` 列（`VARCHAR(16) NOT NULL DEFAULT 'platform'`，存量行自动归类为平台用户，**零回填、零停服**）；② 建 `ext_user_identities` 表（四固定字段 + `app_id` / `external_user_id` / `user_id` / `display_name`）；③ 3 条索引：`idx_ext_user_identities_user_id`、`idx_ext_user_identities_tenant_id`、部分唯一索引 `uk_ext_user_identities_app_external`（`(tenant_id, app_id, external_user_id) WHERE deleted_at IS NULL`，原生 SQL 创建） |

| m20260928_000002 | `m20260928_000002_tenant_keys.rs` | 增量：租户 key（ADR-057 决策 2 / 14，plan 057-058 步骤 05）—— ① 建 `sys_tenant_keys` 表（四固定字段 + `key_id` / `secret_hash`（`VARCHAR(64)` 定长，SHA-256 hex 恒 64 字符，换算法必然改长度、在 DDL 层可见）/ `app_id` / `status`（默认 `active`）/ `expires_at`（毫秒时间戳，可空）/ `name`（备注名，可空））；② 2 条索引：部分唯一 `uk_tenant_keys_key_id`（`key_id WHERE deleted_at IS NULL`，原生 SQL 创建——sea-query 的 Index builder 无 condition 方法）与普通 `idx_tenant_keys_tenant_id`。**不设 `last_used_at`**（key 校验在每请求热路径，逐请求 UPDATE 属写放大）；`app_id` **不建唯一索引**（同租户下多把 key 复用同一 `app_id` 是轮换的常态） |
| m20261104_000001 | `m20261104_000001_llm_usage_records.rs` | 增量：LLM 调用 usage 计费记录（ADR-061）——建 `llm_usage_records` 表（四固定字段 + `conversation_id` / `user_id` / `batch` / `turn` / `model_name` / `input_tokens` / `output_tokens` / `cost_usd`）+ 2 条索引：`idx_llm_usage_records_user`（`tenant_id` + `user_id` 复合）、`idx_llm_usage_records_conversation` | 
| m20261104_000002 | `m20261104_000002_model_pricing.rs` | 增量：模型单价可配置与计费拍照（ADR-063）——`llm_models` 增 `input_price` / `output_price`（`DOUBLE PRECISION NOT NULL DEFAULT 0.0`，元/M 每百万 token 人民币单价，0.0 = 未定价）；`llm_usage_records` 增 `input_price` / `output_price`（计费时点单价快照，元/M）与 `cost_cny`（本次成本，元）；无新索引 |
| m20261110_000001 | `m20261110_000001_ai_interaction_logs.rs` | 增量：AI 交互可观测日志（ADR-062）——建 `ai_interaction_logs` 表（四固定字段 + `conversation_id` / `user_id` / `batch` / `turn` / `seq` / `role` / `entry_type` / `content`（JSONB 不截断）/ `model_name` 可空）+ 2 条索引：`idx_ai_interaction_logs_trace`（`conversation_id` + `batch` + `turn` 复合）、`idx_ai_interaction_logs_user`（`tenant_id` + `user_id` 复合） |
| m20261110_000002 | `m20261110_000002_retire_cost_usd.rs` | 增量：退役美元计费口径（ADR-063 修订）——`llm_usage_records` DROP `cost_usd`（人民币 `cost_cny` 为唯一出账口径）；`chat_conversations` 列改名 `max_cost_usd` → `max_cost_cny`、`total_cost_usd` → `total_cost_cny`；`agent_run_snapshots` 列改名 `cost_usd` → `cost_cny`；`agent_defs` 列改名 `max_cost_usd` → `max_cost_cny`；无新索引。逐条独立 `execute_unprepared`（原生 SQL，RENAME 无 IF EXISTS 幂等形式） |

| m20261118_000001 | `m20261118_000001_knowledge_base.rs` | 增量：知识库一期（ADR-064）——`CREATE EXTENSION IF NOT EXISTS vector` + 建 `kb` / `kb_documents` / `kb_chunks`（含 pgvector `embedding` 列）/ `agent_kb_bindings` 4 表 + 4 条 B-tree 索引 + `idx_kb_chunks_hnsw`（HNSW cosine，原生 SQL）；字段与值域见 `database-contract.md` §5 kb 模块、明细见下方「增量迁移（m20261118_000001）」 |
| m20261119_000001 | `m20261119_000001_kb_embedding_model.rs` | 增量：embedding 模型纳入平台模型库统一纳管（ADR-064 修订）——`kb` 增 `embedding_model_id BIGINT NULL`、`llm_models` 增 `embedding_dim INT NULL`；无新索引 |
| m20261120_000001 | `m20261120_000001_kb_dim2048.rs` | 增量：embedding 维度扩展到 2048（ADR-064 修订 2026-11-20，智谱 Embedding-3 等）——`kb` 增 `embedding_dim INT NOT NULL DEFAULT 1024`；`kb_chunks` 增 `embedding_2048 vector(2048) NULL` + `idx_kb_chunks_hnsw_2048`（HNSW cosine，原生 SQL）；写入/检索按 `kb.embedding_dim` 选列 |

| m20261124_000001 | `m20261124_000001_kb_hybrid.rs` | 增量：知识库检索质量二期（ADR-065）——`kb_chunks` 增 `content_tokens text NOT NULL DEFAULT ''`（应用侧分词 FTS tokens）与 `content_tsv tsvector`（生成列 `to_tsvector('simple', content_tokens) STORED`）+ `idx_kb_chunks_tsv`（GIN）；存量 chunk 批量回填 tokens（回填分词与 shared::kb::tokenizer 同口径，单测断言一致） |
| m20261125_000001 | `m20261125_000001_kb_kg.rs` | 增量：知识库三期知识图谱（ADR-067）——三张新表 `kb_entities` / `kb_entity_relations` / `kb_chunk_entities`（部分唯一索引 + HNSW 双向量列，2048 halfvec 表达式索引同 m20261120 口径）；`kb` 增 `kg_enabled BOOLEAN NOT NULL DEFAULT false` |

### 初始迁移（m000001）覆盖范围

- 全部 11 张表的 `CREATE TABLE`
- 全部 18 条关联索引的 `CREATE INDEX`
- 不含 `email` / `phone` 字段（由增量迁移 m000002 添加）

### 增量迁移（m000002）

- `ALTER TABLE sys_users ADD COLUMN email VARCHAR NULL`
- `ALTER TABLE sys_users ADD COLUMN phone VARCHAR NULL`
- 同时作为**增量迁移的标准模板**，展示未来 Entity 加字段后的迁移编写方式。

### 增量迁移（m000003）

- `ALTER TABLE chat_messages ALTER COLUMN content TYPE JSONB USING content::jsonb`
- 将消息 content 从 VARCHAR 改为 JSONB，支持存储结构化 `Vec<ContentBlock>`。
- 使用原生 SQL（`execute_unprepared`），因 sea-query 的 `modify_column` 不支持 PostgreSQL 的 `USING` 子句。

### 增量迁移（m20260804_000001）

一次性将所有 agent 运行时表结构变更合为一个迁移文件：

- `chat_conversations` +5 运行时控制字段：`status` / `max_turns` / `max_cost_usd` / `total_turns` / `total_cost_usd`
- `chat_messages` +1 `turn` 字段（标记消息所属的对话轮次）
- `agent_tool_executions` 新建表（工具调用审计记录）+ 2 条索引
- `mem_cold` +2 字段：`source_conversation_id` / `confidence`
- `mem_warm` +2 字段：`source_conversation_id` / `expires_at`
- `mem_hot` +1 `conversation_id` 字段 + 1 条索引

所有 `ALTER TABLE` 使用 `ADD COLUMN IF NOT EXISTS` 确保幂等。

### 增量迁移（m20260806_000001 / 000002）

演进重构方案（`docs/plans/04-agent-runtime-evolution/`）新增两张表，均为 `entity_base_with_tenant!` 范式（多租户 + 四固定字段）：

- `agent_run_snapshots`：每 conversation 一份最新 run 快照（`status` / `turn` / `cost_usd` / `state` JSONB），是事务性 checkpoint 的落盘点。
- `agent_resume_decisions`：挂起恢复决策（`tool_use_id` / `action` / `mode` / `value` JSONB），供 HITL 恢复流程消费。

索引（命名 `idx_{table}_{col}`）：

| 表 | 索引列 |
|----|--------|
| `agent_run_snapshots` | `conversation_id` |
| `agent_resume_decisions` | `conversation_id` |
| `agent_resume_decisions` | `conversation_id`, `tool_use_id`（复合） |

> 与 `agent-contract.md` §7（checkpoint 唯一写入口）、`database-contract.md` §5（表清单）保持一致。

### 增量迁移（m20260807_000001）

- `ALTER TABLE chat_conversations ALTER COLUMN max_turns SET DEFAULT 0`
- 依据 ADR-005：轮次预算默认无限制；仅改列默认值，存量行数据不变。

### 增量迁移（m20260807_000002）

batch 轮次计数（ADR-006）——三表加 batch 相关列 + 索引调整，up / down 对称：

- `chat_messages` +1 `batch` 列（INTEGER NULL，与 turn 对齐；NULL = 旧数据 / 未关联批次）
- `agent_tool_executions` +1 `batch` 列（INTEGER NOT NULL DEFAULT 0；0 = 旧数据未划分，读取端归一为 batch 1）
- `agent_run_snapshots` +2 列：`batch`（INTEGER NOT NULL DEFAULT 0；恢复时归一为 1）+ `total_turns`（INTEGER NOT NULL DEFAULT 0，会话级累计，恢复现场）
- 索引：`agent_tool_executions` 复合索引 `(conversation_id, turn)` → `(conversation_id, batch, turn)`（`idx_tool_exec_conv_turn` 删除、`idx_tool_exec_conv_batch_turn` 新建）
- `chat_messages` 既有 `conversation_id` 索引不变（查询先按 conversation_id 过滤）

> 与 `database-contract.md` §5/§6（表与索引清单）、`agent-contract.md` §5/§7（batch 语义与 checkpoint 载荷）保持一致。

### 增量迁移（m20260807_000003）

`agent_skills` 建表（多租户技能元数据，plan 08 / ADR-008），`entity_base_with_tenant!` 范式：

- 业务字段：`name` VARCHAR(64) / `description` TEXT / `base_dir` VARCHAR(512) / `source` VARCHAR(16)（builtin / tenant / remote）/ `trust_level` VARCHAR(16)（high / medium / low）/ `version` VARCHAR(32) / `author` VARCHAR(128) / `enabled` BOOLEAN
- 索引：`idx_agent_skills_tenant_enabled`（`tenant_id` + `enabled`）
- 部分唯一索引 `uk_agent_skills_tenant_name`：`(tenant_id, name) WHERE deleted_at IS NULL`（sea-query 无 condition 方法，用原生 SQL `execute_unprepared` 创建）
- `down` 对称：drop 表（索引随表删除）

> 与 `database-contract.md` §5/§6（表与索引清单）、`agent-contract.md` §9（Skill 扩展）保持一致。

### 增量迁移（m20260807_000004）

`agent_mcp_servers` 建表（多租户 MCP server 元数据，ADR-009），`entity_base_with_tenant!` 范式：

- 业务字段：`name` VARCHAR(128) / `description` TEXT / `endpoint` VARCHAR(512) / `transport` VARCHAR(32)（固定 `streamable_http`）/ `auth_type` VARCHAR(16)（none / bearer / api_key）/ `auth_secret` TEXT NULL（AES-256-GCM 加密）/ `enabled` BOOLEAN / `status` VARCHAR(16)（unknown / connected / failed）/ `last_error` TEXT NULL / `last_synced_at` BIGINT NULL
- 索引：`idx_agent_mcp_servers_tenant_enabled`（`tenant_id` + `enabled`）
- 部分唯一索引 `uk_agent_mcp_servers_tenant_name`：`(tenant_id, name) WHERE deleted_at IS NULL`（原生 SQL `execute_unprepared` 创建）
- `down` 对称：drop 表（索引随表删除）

> 与 `database-contract.md` §5/§6（表与索引清单）、ADR-009 保持一致。

### 增量迁移（m20260928_000001）

外部用户身份（ADR-058 决策 2 / 4，plan 057-058 步骤 01），两件事合一个迁移文件：

1. **`sys_users` +1 `kind` 列**：`VARCHAR(16) NOT NULL DEFAULT 'platform'`
   ——存量行由默认值自动归类为平台用户，**零回填、零停服**；值域见 `database-contract.md` §5。
2. **`ext_user_identities` 建表**（`entity_base_with_tenant!` 范式）：业务字段
   `app_id` VARCHAR(64) / `external_user_id` VARCHAR / `user_id` BIGINT（指向影子 `sys_users.id`，
   **不建外键**）/ `display_name` VARCHAR NULL（开户快照）。

索引（3 条）：

| 名称 | 列 | 类型 |
|---|---|---|
| `idx_ext_user_identities_user_id` | `user_id` | 普通 |
| `idx_ext_user_identities_tenant_id` | `tenant_id` | 普通 |
| `uk_ext_user_identities_app_external` | `(tenant_id, app_id, external_user_id)` | **部分唯一**，`WHERE deleted_at IS NULL`（原生 SQL `execute_unprepared` 创建——sea-query 的 Index builder 无 condition 方法） |

`down` **MUST** 反序：先 drop 表（索引随表删除），再 drop `sys_users.kind` 列。

### 增量迁移（m20260928_000002）

租户 key（ADR-057 决策 2 / 14，plan 057-058 步骤 05）：

- **`sys_tenant_keys` 建表**（`entity_base_with_tenant!` 范式）：业务字段
  `key_id` VARCHAR(64) / `secret_hash` VARCHAR(64)（SHA-256 hex 定长）/ `app_id` VARCHAR(64) /
  `status` VARCHAR(16) DEFAULT `'active'` / `expires_at` BIGINT NULL（毫秒时间戳）/ `name` VARCHAR(128) NULL。
- 索引（2 条）：

| 名称 | 列 | 类型 |
|---|---|---|
| `uk_tenant_keys_key_id` | `(key_id)` | **部分唯一**，`WHERE deleted_at IS NULL`（原生 SQL 创建） |
| `idx_tenant_keys_tenant_id` | `tenant_id` | 普通 |

- **不设 `last_used_at`**：key 校验在每请求热路径，逐请求 UPDATE 属写放大。
- **`app_id` 不建唯一索引**：同租户下多把 key 复用同一 `app_id` 是轮换的常态。
- `down` **MUST** 反序：drop 表（索引随表删除）。

> 与 `database-contract.md` §5（两张新表与 `sys_users.kind`）、§6（索引清单与部分唯一索引说明段）
> 保持一致；两迁移均在 `/app-key` 签发第一把 key 之前执行即可（见步骤 09 的发布顺序）。

---

### 增量迁移（m20261118_000001）

知识库一期（ADR-064）：

- **`CREATE EXTENSION IF NOT EXISTS vector`**：目标 PG 必须允许安装 pgvector 扩展（自建 Docker 镜像已内置；托管 PG 需确认），不可安装时迁移在此报错并明确提示部署约束。
- 建 4 表（`entity_base_with_tenant!` 范式）：`kb` / `kb_documents` / `kb_chunks` / `agent_kb_bindings`（字段见 `database-contract.md` §5 kb 模块）。
- 索引（5 条）：4 条普通 B-tree + `idx_kb_chunks_hnsw`（`USING hnsw (embedding vector_cosine_ops)`，原生 SQL——sea-query 无 HNSW DSL）。
- `down` **MUST** 反序 drop 4 表（索引随表删除）；**不 `DROP EXTENSION vector`**（可能被其他对象使用）。

---

## 5. 迁移脚本编写规范

### 结构模板

```rust
use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, ColumnDef, Table};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 正向迁移 DDL
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // 回滚 DDL（反序操作）
    }
}
```

### 保证

- 每个迁移 **MUST** 实现 `up()`（正向）和 `down()`（回滚）。
- `down()` **MUST** 撤销 `up()` 的所有变更（反序操作）。
- `down()` 中 DROP TABLE **MUST** 按反依赖顺序执行（子表先于父表）。

### 字段类型映射

| Rust 类型 | PostgreSQL 类型 |
|-----------|-----------------|
| `i64` | `BIGINT` |
| `i32` | `INTEGER` |
| `String` | `VARCHAR` |
| `Option<String>` | `VARCHAR NULL` |
| `Option<i64>` | `BIGINT NULL` |

### 基础字段辅助函数

初始迁移提供可复用的列定义辅助函数：

| 函数 | 生成列 | 约束 |
|------|--------|------|
| `col_id()` | `id` | `BIGINT NOT NULL PRIMARY KEY` |
| `col_tenant()` | `tenant_id` | `BIGINT NOT NULL` |
| `col_created()` | `created_at` | `BIGINT NOT NULL` |
| `col_updated()` | `updated_at` | `BIGINT NOT NULL` |
| `col_deleted()` | `deleted_at` | `BIGINT NULL` |

---

## 6. 新增迁移流程（Entity 变更后）

当 Entity 定义发生变化（新增字段、新增表、修改字段类型等）时：

1. **修改 Entity 定义**（`shared/models/`）
2. **创建迁移脚本**：复制 `m20260801_000002_add_user_email_phone.rs` 为新文件，改名、改内容
3. **注册迁移**：在 `migration/mod.rs` 的 `Migrator::migrations()` 列表末尾追加
4. **执行迁移**：`cargo run -- migration`
5. **验证**：确认数据库 schema 与 Entity 定义一致

### 迁移 vs Entity 的一致性保证

- 迁移脚本是 **数据库 schema 的唯一真实来源**。
- Entity 定义是 **ORM 查询的类型来源**。
- 两者 **MUST** 保持一致：Entity 声明了字段，迁移脚本就必须创建对应列。
- 迁移脚本创建了列，Entity 就必须声明对应字段。
- 不一致会导致运行时查询错误。

---

## 7. 已废弃的迁移方式

### CREATE TABLE IF NOT EXISTS（已废弃）

项目早期使用 `auto.rs` 的 `Schema::create_table_from_entity` + `IF NOT EXISTS` 方案。

**已废弃原因**：`CREATE TABLE IF NOT EXISTS` 在表已存在时整条跳过，PostgreSQL 不做 schema diff，导致 Entity 新增字段无法同步到已有表。

**当前方案**：sea-orm-migration 版本化迁移，支持增量 `ALTER TABLE`。

---

## 8. 配置依赖

迁移使用与 Gateway/Worker 相同的数据库配置：

| 配置项 | 说明 |
|--------|------|
| `[database] host` | PostgreSQL 主机 |
| `[database] port` | PostgreSQL 端口 |
| `[database] username` | 数据库用户名 |
| `[database] password` | 数据库密码 |
| `[database] database` | 数据库名 |

- 迁移 **MUST** 使用与运行时相同的数据库连接（`shared::db::connector::connect`）。
- 迁移 **MUST NOT** 连接到不同的数据库实例。
