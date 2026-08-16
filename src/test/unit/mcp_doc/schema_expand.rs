//! `mcp_server::spec::schema_query` 模块测试——schema 按名解析 + $ref 递归展开。
//!
//! 覆盖：嵌套 $ref 展开；循环引用标注；深度截断；缺失 ref 标注；Raw 透传；名称归一化。

use crate::mcp_server::spec::model::SpecDoc;
use crate::mcp_server::spec::schema_query::{ExpandOptions, SchemaResolver, schema_to_json};

/// 构造含嵌套 / 循环 / 缺失 / Raw 形态 schema 的 fixture
fn fixture_yaml() -> &'static str {
    r#"
openapi: 3.1.0
info:
  title: Fixture
  version: 1.0.0
paths: {}
components:
  schemas:
    A:
      type: object
      description: 外层
      properties:
        b:
          $ref: '#/components/schemas/B'
    B:
      type: object
      properties:
        name:
          type: string
        a:
          $ref: '#/components/schemas/A'
    Broken:
      $ref: '#/components/schemas/DoesNotExist'
    RawHolder:
      oneOf:
        - type: string
        - type: integer
"#
}

/// 构造 fixture resolver
fn fixture_resolver() -> SchemaResolver {
    let v: serde_yml::Value = serde_yml::from_str(fixture_yaml()).expect("测试 YAML 应可解析");
    let spec = SpecDoc::from_value(&v, "test.yaml", 0);
    SchemaResolver::new(&spec)
}

#[test]
fn 嵌套ref_递归展开为自包含树() {
    let resolver = fixture_resolver();
    let a = resolver.by_name("A").expect("应有 A");
    let json = resolver.expand(a, ExpandOptions::default());
    assert_eq!(json["type"], serde_json::json!("object"));
    assert_eq!(json["description"], serde_json::json!("外层"));
    // 嵌套 $ref B 已就地展开，其内部 name / a 均可直达
    assert_eq!(json["properties"]["b"]["properties"]["name"]["type"], serde_json::json!("string"));
    // 顶层展开结果不含裸 $ref（循环标注除外）
    assert!(json["properties"]["b"].get("$ref").is_none());
}

#[test]
fn 循环引用_输出circular标注不炸栈() {
    let resolver = fixture_resolver();
    let a = resolver.by_name("A").unwrap();
    let json = resolver.expand(a, ExpandOptions::default());
    // 展开链 A → b(B) → a(A) → b(B)：再次遇到 B 时输出 $ref + note: circular
    let back_ref = &json["properties"]["b"]["properties"]["a"]["properties"]["b"];
    assert_eq!(back_ref["$ref"], serde_json::json!("#/components/schemas/B"));
    assert_eq!(back_ref["note"], serde_json::json!("circular"));
}

#[test]
fn 深度截断_达到max_depth保留ref() {
    let resolver = fixture_resolver();
    let a = resolver.by_name("A").unwrap();
    // max_depth=1：A 展开一层（depth 0→1），B 内部的 a（Ref A）达到深度上限 → 保留 $ref
    let json = resolver.expand(a, ExpandOptions { max_depth: 1 });
    assert_eq!(json["type"], serde_json::json!("object"));
    let a_ref = &json["properties"]["b"]["properties"]["a"];
    assert_eq!(a_ref["$ref"], serde_json::json!("#/components/schemas/A"));
    assert!(a_ref.get("note").is_none(), "深度截断不带 note，仅保留 $ref");
}

#[test]
fn 缺失ref_输出missing标注不中断() {
    let resolver = fixture_resolver();
    let broken = resolver.by_name("Broken").unwrap();
    let json = resolver.expand(broken, ExpandOptions::default());
    assert_eq!(json["$ref"], serde_json::json!("#/components/schemas/DoesNotExist"));
    assert_eq!(json["note"], serde_json::json!("missing"));
}

#[test]
fn raw透传_oneOf原样保留() {
    let resolver = fixture_resolver();
    let raw = resolver.by_name("RawHolder").unwrap();
    let json = resolver.expand(raw, ExpandOptions::default());
    assert_eq!(json["oneOf"][0]["type"], serde_json::json!("string"));
    assert_eq!(json["oneOf"][1]["type"], serde_json::json!("integer"));
}

#[test]
fn 名称归一化_完整ref路径与大小写() {
    let resolver = fixture_resolver();
    // 裸名称（大小写不敏感）
    assert!(resolver.by_name("a").is_some());
    // 完整 ref 路径
    assert!(resolver.by_name("#/components/schemas/B").is_some());
    // 不存在
    assert!(resolver.by_name("NoSuch").is_none());
}

#[test]
fn schema_to_json_纯结构映射() {
    let resolver = fixture_resolver();
    let a = resolver.by_name("A").unwrap();
    // 不含展开：b 处保留 $ref 原样
    let json = schema_to_json(a);
    assert_eq!(json["properties"]["b"]["$ref"], serde_json::json!("#/components/schemas/B"));
}
