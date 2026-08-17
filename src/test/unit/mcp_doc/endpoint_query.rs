//! `mcp_server::spec::index` 模块测试——端点查询索引（list_endpoints / get_endpoint）。
//!
//! 覆盖：tag / path / method / keyword 过滤（AND）；大小写不敏感；limit 截断 + total；
//! `(method, path)` 定位；无 operationId 端点；auth 推导（x-auth → security 兜底 → None）。

use crate::mcp_server::spec::index::{EndpointFilter, EndpointIndex, to_detail};
use crate::mcp_server::spec::model::SpecDoc;
use crate::mcp_server::spec::schema_query::SchemaResolver;

/// 构造含 4 个端点 + 2 个 schema 的 fixture spec
fn fixture_yaml() -> &'static str {
    r#"
openapi: 3.1.0
info:
  title: Fixture
  version: 1.0.0
paths:
  /auth/login:
    post:
      tags: [auth]
      operationId: auth_login
      summary: 用户登录
      responses:
        '200':
          description: ok
          content:
            application/json:
              schema:
                $ref: '#/components/schemas/LoginResponse'
  /message/list:
    get:
      tags: [message]
      summary: 消息列表
      parameters:
        - name: conversation_id
          in: query
          required: true
          schema:
            type: integer
      responses:
        '200':
          description: ok
  /message/create:
    post:
      tags: [message]
      summary: 创建消息
      x-auth: admin
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: '#/components/schemas/MessageDTO'
      responses:
        '200':
          description: ok
  /tenant/{id}:
    get:
      tags: [tenant]
      summary: 租户详情
      security:
        - bearer_jwt: []
      responses:
        '200':
          description: ok
components:
  schemas:
    LoginResponse:
      type: object
      properties:
        token:
          type: string
    MessageDTO:
      type: object
      properties:
        id:
          type: integer
        title:
          $ref: '#/components/schemas/TitleDTO'
    TitleDTO:
      type: object
      properties:
        text:
          type: string
"#
}

/// 构造 fixture 索引
fn fixture_index() -> EndpointIndex {
    let v: serde_yml::Value = serde_yml::from_str(fixture_yaml()).expect("测试 YAML 应可解析");
    let spec = SpecDoc::from_value(&v, "test.yaml", 0);
    EndpointIndex::build(&spec)
}

#[test]
fn 全量枚举_按路径与方法排序() {
    let index = fixture_index();
    assert_eq!(index.total(), 4);
    let (total, items) = index.list(&EndpointFilter::default(), 50);
    assert_eq!(total, 4);
    assert_eq!(items.len(), 4);
    // 排序：path 字典序 + method
    let paths: Vec<&str> = items.iter().map(|i| i.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["/auth/login", "/message/create", "/message/list", "/tenant/{id}"]
    );
    // 摘要字段
    let login = items.iter().find(|i| i.path == "/auth/login").unwrap();
    assert_eq!(login.method, "POST");
    assert_eq!(login.tag, "auth");
    assert_eq!(login.operation_id.as_deref(), Some("auth_login"));
}

#[test]
fn tag过滤_精确匹配且大小写不敏感() {
    let index = fixture_index();
    let filter = EndpointFilter {
        tag: Some("MESSAGE".to_string()),
        ..Default::default()
    };
    let (total, items) = index.list(&filter, 50);
    assert_eq!(total, 2);
    assert!(items.iter().all(|i| i.tag == "message"));
}

#[test]
fn path子串过滤_大小写不敏感() {
    let index = fixture_index();
    let filter = EndpointFilter {
        path: Some("MESSAGE".to_string()),
        ..Default::default()
    };
    let (total, items) = index.list(&filter, 50);
    assert_eq!(total, 2);
    assert!(items.iter().all(|i| i.path.starts_with("/message")));
}

#[test]
fn method过滤_大小写不敏感() {
    let index = fixture_index();
    let filter = EndpointFilter {
        method: Some("post".to_string()),
        ..Default::default()
    };
    let (total, _) = index.list(&filter, 50);
    assert_eq!(total, 2); // /auth/login POST + /message/create POST
}

#[test]
fn keyword过滤_匹配summary与operationId() {
    let index = fixture_index();
    // summary 命中
    let filter = EndpointFilter {
        keyword: Some("消息".to_string()),
        ..Default::default()
    };
    let (total, _) = index.list(&filter, 50);
    assert_eq!(total, 2);
    // operationId 命中（大小写不敏感）
    let filter = EndpointFilter {
        keyword: Some("AUTH_LOGIN".to_string()),
        ..Default::default()
    };
    let (total, items) = index.list(&filter, 50);
    assert_eq!(total, 1);
    assert_eq!(items[0].path, "/auth/login");
    // 无命中
    let filter = EndpointFilter {
        keyword: Some("不存在关键词".to_string()),
        ..Default::default()
    };
    let (total, _) = index.list(&filter, 50);
    assert_eq!(total, 0);
}

#[test]
fn 多条件AND语义() {
    let index = fixture_index();
    // path 命中 2 条 + method=GET → 1 条
    let filter = EndpointFilter {
        path: Some("message".to_string()),
        method: Some("GET".to_string()),
        ..Default::default()
    };
    let (total, items) = index.list(&filter, 50);
    assert_eq!(total, 1);
    assert_eq!(items[0].path, "/message/list");
    // 与 tag 冲突 → 0 条
    let filter = EndpointFilter {
        path: Some("message".to_string()),
        tag: Some("auth".to_string()),
        ..Default::default()
    };
    let (total, _) = index.list(&filter, 50);
    assert_eq!(total, 0);
}

#[test]
fn limit截断_total仍为全量() {
    let index = fixture_index();
    let (total, items) = index.list(&EndpointFilter::default(), 2);
    assert_eq!(total, 4, "total 反映过滤后全量");
    assert_eq!(items.len(), 2, "limit 截断返回");
}

#[test]
fn 按方法路径精确定位_大小写不敏感() {
    let index = fixture_index();
    let entry = index
        .get_by_key("post", "/MESSAGE/CREATE")
        .expect("应定位到 /message/create POST");
    assert_eq!(entry.method, "POST");
    assert_eq!(entry.path, "/message/create");
    assert!(index.get_by_key("get", "/message/create").is_none(), "方法不匹配");
    assert!(index.get_by_key("post", "/not/exist").is_none(), "路径不存在");
}

#[test]
fn auth推导_x_auth优先security兜底无标注为None() {
    let index = fixture_index();
    let (_, items) = index.list(&EndpointFilter::default(), 50);
    let auth_of = |path: &str| {
        items
            .iter()
            .find(|i| i.path == path)
            .and_then(|i| i.auth.clone())
    };
    // x-auth: admin → admin
    assert_eq!(auth_of("/message/create").as_deref(), Some("admin"));
    // 无 x-auth 但 security 非空 → jwt（保守兜底）
    assert_eq!(auth_of("/tenant/{id}").as_deref(), Some("jwt"));
    // 完全无标注 → None
    assert_eq!(auth_of("/auth/login"), None);
    assert_eq!(auth_of("/message/list"), None);
}

#[test]
fn to_detail_完整契约含展开与鉴权() {
    let index = fixture_index();
    let v: serde_yml::Value = serde_yml::from_str(fixture_yaml()).expect("测试 YAML 应可解析");
    let spec = SpecDoc::from_value(&v, "test.yaml", 0);
    let resolver = SchemaResolver::new(&spec);

    let entry = index.get_by_key("post", "/message/create").unwrap();
    let detail = to_detail(entry, resolver.as_resolver());
    assert_eq!(detail.method, "POST");
    assert_eq!(detail.path, "/message/create");
    assert_eq!(detail.auth.as_deref(), Some("admin"));
    assert_eq!(detail.operation_id, None); // namespace 端点无 operationId
    // 请求体 $ref 已展开为自包含树
    let rb = detail.request_body.expect("应有请求体");
    assert_eq!(rb["required"], serde_json::json!(true));
    let schema = &rb["content"]["application/json"];
    assert_eq!(schema["type"], serde_json::json!("object"));
    assert_eq!(schema["properties"]["title"]["properties"]["text"]["type"], serde_json::json!("string"));

    // 无 x-auth 但有 security → auth = jwt（to_detail 同源推导）
    let tenant = index.get_by_key("get", "/tenant/{id}").unwrap();
    let detail = to_detail(tenant, resolver.as_resolver());
    assert_eq!(detail.auth.as_deref(), Some("jwt"));

    // 完全无标注 → None
    let login = index.get_by_key("post", "/auth/login").unwrap();
    let detail = to_detail(login, resolver.as_resolver());
    assert_eq!(detail.auth, None);
}
