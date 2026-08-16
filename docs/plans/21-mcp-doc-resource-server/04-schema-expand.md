# 步骤 4：schema 按名解析与 $ref 递归展开

> 文件：`src/mcp_server/spec/schema_query.rs`（新增）、`src/test/unit/mcp_doc/schema_expand.rs`（新增）
> 依赖：[步骤 2](./02-spec-model.md)（SpecDoc / SchemaValue）

---

## 目标

实现 component schema 的按名解析与 `$ref` 递归展开：`get_schema` 工具按名称取出 schema 并展开为自包含的 JSON 树（嵌套 `$ref` 就地替换为真实结构），同时提供 `SchemaResolver` 供步骤 3 的 `EndpointDetail` 生成时复用；对**循环引用**与**深度失控**做确定性保护，保证任何 spec 都不会导致死循环或爆炸性输出。

---

## 模块结构

```
src/mcp_server/spec/
└── schema_query.rs      ← SchemaResolver（$ref 解析 + 展开）+ 深度/循环保护
src/test/unit/mcp_doc/
├── mod.rs               ← +pub mod schema_expand;
└── schema_expand.rs     ← 展开 / 循环引用 / 深度截断 / 缺失 ref 单测
```

---

## 核心定义

```rust
use crate::mcp_server::spec::model::{SchemaValue, SpecDoc};

/// $ref 解析器：按名称取 schema 并递归展开。
///
/// 由 SpecDoc 构建（只读），供 get_schema 工具与 EndpointDetail 生成共用。
#[derive(Debug, Clone)]
pub struct SchemaResolver {
    schemas: std::collections::HashMap<String, SchemaValue>,
}

/// 展开控制参数
#[derive(Debug, Clone, Copy)]
pub struct ExpandOptions {
    /// 最大递归深度（默认 5，上限 10；超出深度处保留 $ref 原样）
    pub max_depth: usize,
}

impl SchemaResolver {
    /// 从 SpecDoc.components.schemas 构建（key 归一化：去 "#/components/schemas/" 前缀）
    pub fn new(spec: &SpecDoc) -> Self { { ... } }

    /// 按名称解析 schema（名称大小写不敏感）；不存在返回 None
    pub fn by_name(&self, name: &str) -> Option<&SchemaValue> { { ... } }

    /// 递归展开为自包含 JSON 树（核心入口）
    ///
    /// - `$ref` → 查表 → 以展开结果替换；**循环引用**：当前展开栈中已出现的
    ///   schema 名称不再下钻，输出 `{"$ref": "#/components/schemas/XXX", "note": "circular"}`
    ///   标注（见设计要点 3）
    /// - 深度达到 max_depth → 保留 `{"$ref": "..."}` 不再展开
    /// - 缺失的 $ref → 输出 `{"$ref": "...", "note": "missing"}`
    /// - Object / Array / Primitive / Raw 各形态递归映射为 serde_json::Value
    pub fn expand(&self, value: &SchemaValue, opts: ExpandOptions) -> serde_json::Value { { ... } }

    /// 供步骤 3 使用的 trait 化视图（避免 index → schema_query 反向耦合）
    pub fn as_resolver(&self) -> &dyn SchemaResolverTrait { { ... } }
}

/// 展开接口（步骤 3 的 EndpointDetail 生成依赖此 trait，而非具体类型）
pub trait SchemaResolverTrait {
    /// 展开单个 schema 值（默认选项）
    fn expand_default(&self, v: &SchemaValue) -> serde_json::Value;
    /// 判断名称是否存在于组件表中（缺失 ref 时输出提示）
    fn contains(&self, name: &str) -> bool;
}

/// SchemaValue → JSON（不含展开，纯结构映射，供 Raw 透传与展示）
pub fn schema_to_json(v: &SchemaValue) -> serde_json::Value { { ... } }
```

---

## 调用关系

```
get_schema 工具（步骤 5）
  └─ resolver.by_name(name)                ← 不存在 → 返回错误提示（列出相近名称）
       └─ resolver.expand(schema, opts)    ← $ref 递归展开（带循环/深度保护）
            └─ serde_json::Value（自包含 JSON 树）→ 工具返回

get_endpoint 工具（步骤 3 + 5）
  └─ index::to_detail(entry, &resolver)    ← 参数/请求体/响应内的 schema 逐处 expand
```

---

## 设计要点

1. **`$ref` 是自包含化的唯一缺口**：spec 中 schema 大量以 `$ref: '#/components/schemas/XXX'` 交叉引用（DTO 引用嵌套 DTO、分页结构引用列表等）。LLM 无法可靠地「看到 ref 再手动查表」，`get_schema` 存在的意义就是替模型完成这步——展开后的树可直接消费，这正是 ADR-029 决策 3 将「schema 展开」单独成工具的理由。

2. **名称归一化统一处理 ref 前缀**：`$ref` 值统一为 `#/components/schemas/XXX` 形态（utoipa 输出即此格式），`by_name` / 展开时对「完整 ref 路径」与「裸名称」两种输入都归一化处理，`get_schema` 工具参数只需传裸名称（如 `UserDTO`），降低 LLM 输入负担。

3. **循环引用不炸栈**：OpenAPI 允许循环 ref（本项目典型如分页/树形结构），若不做保护会无限递归。方案：展开时维护**当前展开栈**（正在展开的 schema 名集合），再次遇到同名 → 输出 `{"$ref": ..., "note": "circular"}` 停止下钻。循环标注保留 ref 值，让客户端知道「这里本来指向哪里」。

4. **深度上限双保险**：除循环检测外另设 `max_depth`（默认 5 / 上限 10，工具参数可调）——即使无循环（长链 $ref），也防止嵌套过深导致输出爆炸；达到深度处保留 `$ref` 原样，客户端可对剩余部分按需二次调用 `get_schema` 继续下钻（与「按需拉取」思想一致）。

5. **缺失 ref 显式标注而非报错**：spec 由 gen-doc 生成本不应缺失，但容错处理输出 `note: "missing"` 而非中断整个端点契约——查询工具是「读文档」场景，部分缺失不应让整个查询失败；`get_server_info` 可汇总缺失 ref 计数辅助发现 spec 问题。

6. **trait 化解耦步骤 3/4 的依赖方向**：`index.rs` 的 `to_detail` 需要展开能力但不应反向 `use schema_query` 的具体类型（同目录内模块仍要边界清晰）；定义 `SchemaResolverTrait` 最小接口，`EndpointIndex` 接受 `&dyn SchemaResolverTrait`，两个模块可独立演进、独立单测。
