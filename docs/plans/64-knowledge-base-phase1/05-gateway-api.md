# 05 gateway 管理 API + agent 关联 API

## `src/gateway/handler/business/kb.rs`（新建）

Namespace `/kb`（对齐 memory.rs 的 View 框架 + 自定义端点）：

| 方法/路径 | 说明 |
|---|---|
| POST `/create` | 创建知识库（name/description），tenant 取自 auth |
| GET `/list` | 分页列表（软删过滤） |
| GET `/{id}` | 详情 |
| DELETE `/{id}` | 软删（级联软删 documents/chunks/binding 清理） |
| POST `/{id}/documents` | 上传 markdown（multipart 或 JSON `{title, content}`，扩展名校验 → parser 注册表 fail-fast）→ kb_documents(status=uploaded) |
| GET `/{id}/documents` | 文档列表（含 status/进度/chunk_count/error） |
| GET `/{id}/documents/{doc_id}` | 文档详情 |
| POST `/{id}/documents/{doc_id}/retry` | failed → uploaded 重试 |
| DELETE `/{id}/documents/{doc_id}` | 软删文档 + 其 chunks |
| POST `/{id}/documents/{doc_id}/re-embed` | 置 stale=true，走补跑重建 |
| GET `/{id}/agents` / POST `/{id}/agents` / DELETE `/bindings/{binding_id}` | agent 关联管理（enabled 开关） |

- DTO 归 `src/shared/schema/kb.rs`（utoipa ToSchema/IntoParams），mod.rs 注册。
- 作用域：`Resource` 以 tenant 为归属（对齐 usage/memory 带 tenant 资源）。
- `router.rs`：business mod 注册 `kb`，Namespace 列表追加。

## spec 同步

- `spec/api-contract.md` 增补 `/kb` 资源段；`spec/database-contract.md` 增补 4 表；`spec/migration-contract.md` 增补迁移条目；`spec/agent-contract.md` 增补 kb_search 工具与门禁语义。
