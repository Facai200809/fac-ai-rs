# 步骤 5：OpenAPI schema 类型验证

> 文件：`src/test/unit/snowflake_serde.rs`（追加用例，或启动 gateway 人工核对）
> 依赖：[步骤 2](./02-system-dto.md)、[步骤 3](./03-chat-memory-agent-dto.md)

---

## 目标

验证 utoipa 生成的 OpenAPI schema 中，雪花 ID 字段类型为 `string`（即 `#[schema(value_type=String)]` 生效），避免「实际输出 string 但 Swagger 文档显示 integer」的不一致。

---

## 核心定义（验证方式）

方式 A（推荐，自动化）：通过 utoipa `ToSchema` trait 反射在单测中断言：

```rust
#[test]
fn openapi_schema_雪花id字段类型为string() {
    // let schema = <Conversation as utoipa::ToSchema>::schema();
    // 从 schema.properties 中取 id 字段，断言其 type == "string"
    // （具体取值路径依 utoipa 5 的 schema 结构，实现时确认）
    { ... }
}
```

方式 B（兜底，人工）：启动 gateway 后访问 `/api-docs/openapi.json` 或 Swagger UI，核对各 DTO 的 id / *_id 字段类型显示为 string。

---

## 调用关系

```
步骤 02/03 标注 #[schema(value_type = String)]
    └── utoipa 编译期生成 schema
            └── ToSchema::schema() 返回 Schema { type: String }
                    └── 单测断言 / Swagger UI 显示
```

---

## 设计要点

1. **utoipa schema 反射**：`<T as ToSchema>::schema()` 可在单测中取出生成的 schema 对象，断言字段 type。
2. **双标注缺一不可**：若漏加 `#[schema(value_type=String)]`，serde 输出 string 但 Swagger 显示 integer，误导前端按数字集成 → 仍会触发精度 bug。
3. **SHOULD 而非 MUST 自动化**：若 utoipa 5 的 schema 内部结构反射断言编写成本过高，可降级为方式 B（启动 gateway 人工核对 Swagger UI），并在验收记录中注明。
4. **覆盖范围**：至少验证 Conversation（含多 ID）与 User（含 Option group_id）两个代表性 DTO 即可，其余同构。
