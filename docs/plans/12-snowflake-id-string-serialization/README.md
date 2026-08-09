# 计划：Gateway 响应雪花 ID 序列化为 String（ADR-015）

> 依据决策：[ADR-015](../../../decisions/015-snowflake-id-string-serialization.md)
> 行为契约：[api-contract.md §6 雪花 ID 序列化保证](../../../spec/api-contract.md)

## 目标

将 gateway 所有响应 DTO 中的雪花 ID 字段（i64）序列化为 JSON **string**，根治前端 JS 精度截断（`Number.MAX_SAFE_INTEGER` = 2^53−1 上限）。

验证命令：`cargo test --lib snowflake` + 启动 gateway 检查 `/api-docs/openapi.json` 中 ID 字段类型为 string。

## 架构总览

```
src/shared/schema/
├── mod.rs              ← 登记 pub mod serde_helpers
├── serde_helpers.rs    ← 【新增】serialize_snowflake_id / serialize_opt_snowflake_id
├── system.rs           ← 标注 Tenant/User/Group/AccessLog/AgentLog
├── chat.rs             ← 标注 Conversation/MessageRecord
├── memory.rs           ← 标注 MemoryRecord
└── agent.rs            ← 标注 ToolExecutionRecord

src/test/unit/
└── snowflake_serde.rs  ← 【新增】序列化输出类型验证
```

## 步骤索引

| 步骤 | 文件 | 内容摘要 | 依赖 |
|------|------|----------|------|
| 01 | [serialize-helpers.md](./01-serialize-helpers.md) | 新建 serde 辅助序列化函数模块 | — |
| 02 | [system-dto.md](./02-system-dto.md) | system.rs 5 个 DTO 字段标注 | 01 |
| 03 | [chat-memory-agent-dto.md](./03-chat-memory-agent-dto.md) | chat/memory/agent DTO 字段标注 | 01 |
| 04 | [unit-tests.md](./04-unit-tests.md) | 序列化输出类型单元测试 | 02, 03 |
| 05 | [openapi-verification.md](./05-openapi-verification.md) | OpenAPI schema 类型验证 | 02, 03 |
| 06 | [frontend-cleanup.md](./06-frontend-cleanup.md) | ag-console 移除 text+regex workaround（SHOULD） | 02, 03 |

## 依赖关系图

```
        01 (helpers)
       /            \
   02 (system)   03 (chat/memory/agent)
      \     |      /
   04 (tests)  05 (openapi)
        \     /
       06 (frontend, SHOULD)
```

- 02 与 03 可并行（均只依赖 01）
- 04 / 05 依赖 02 + 03 完成
- 06 为前端独立管线（ADR-011），非 Rust selfcheck 范围

## 约定

- **依赖方向**：辅助函数放 `shared/schema`（叶子模块），不新增跨模块依赖
- **字段类型保持 `i64` 不变**：DB / `model_dto!` 宏 / `From<Model>` 零改动，仅序列化输出 string
- **请求 DTO 不动**：ADR-015 仅约束响应序列化
- **时间戳 / 小整数字段不动**：`created_at` / `updated_at` / `turn` / `batch` 等保持数字
- **中文注释，绝对路径 import**（`use crate::shared::...`）
