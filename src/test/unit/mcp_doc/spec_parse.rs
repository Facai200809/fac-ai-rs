//! `mcp_server::spec` 模块测试——openapi.yaml 宽松解析（model.rs + loader.rs）。
//!
//! 覆盖：真实 gen-doc 片段解析；`{}` 空对象 schema；`type: [integer, 'null']`；
//! `$ref` 兄弟字段；未知字段忽略；文件缺失报错提示；`x-auth` / `security` 抽取。

use crate::mcp_server::spec::model::{SchemaValue, SpecDoc};

/// 构造真实 gen-doc 形态的最小 spec（含 paths / components / tags / x-auth / security）
fn fixture_yaml() -> &'static str {
    r#"
openapi: 3.1.0
info:
  title: MAS API
  version: 1.0.0
  description: MAS 多租户智能体服务平台 HTTP API
tags:
  - name: auth
    description: 认证
  - name: message
paths:
  /auth/login:
    post:
      tags: [auth]
      operationId: auth_login
      summary: 用户登录
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: '#/components/schemas/LoginRequest'
              description: 登录请求（$ref 兄弟字段）
      responses:
        '200':
          description: 登录成功
          content:
            application/json:
              schema:
                $ref: '#/components/schemas/LoginResponse'
        '422':
          description: 参数错误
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
            format: int64
      responses:
        '200':
          description: 消息列表
          content:
            application/json:
              schema:
                type: array
                items:
                  $ref: '#/components/schemas/MessageDTO'
  /message/create:
    post:
      tags: [message]
      x-auth: admin
      security:
        - bearer_jwt: []
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              properties:
                content:
                  type: string
                meta: {}
              required: [content]
      responses:
        '200':
          description: 创建成功
          content:
            application/json:
              schema:
                $ref: '#/components/schemas/MessageDTO'
  /message/{id}/delete:
    delete:
      tags: [message]
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: integer
      responses:
        '204':
          description: 删除成功
components:
  schemas:
    LoginRequest:
      type: object
      properties:
        username:
          type: string
        password:
          type: string
      required: [username, password]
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
          format: int64
        content:
          type: [string, 'null']
        tags:
          type: array
          items:
            type: string
    ExtraDTO:
      type: object
      properties:
        count:
          type: integer
          default: 0
      additionalProperties: false
"#
}

/// 解析 fixture YAML 为 SpecDoc
fn parse_fixture() -> SpecDoc {
    let v: serde_yml::Value =
        serde_yml::from_str(fixture_yaml()).expect("测试 YAML 应可解析");
    SpecDoc::from_value(&v, "test.yaml", 0)
}

#[test]
fn 真实片段_解析出版本信息与统计() {
    let spec = parse_fixture();
    assert_eq!(spec.openapi, "3.1.0");
    assert_eq!(spec.info.title, "MAS API");
    assert_eq!(spec.info.version, "1.0.0");
    assert_eq!(spec.info.description.as_deref(), Some("MAS 多租户智能体服务平台 HTTP API"));
    // 4 个端点（auth/login POST、message/list GET、message/create POST、message/{id}/delete DELETE）
    assert_eq!(spec.endpoints.len(), 4);
    assert_eq!(spec.schemas.len(), 4);
    assert_eq!(spec.tags.len(), 2);
    assert_eq!(spec.source_path, "test.yaml");
    assert_eq!(spec.file_modified_ms, 0);
}

#[test]
fn 端点_方法路径tag与operationId() {
    let spec = parse_fixture();
    let login = spec
        .endpoints
        .iter()
        .find(|e| e.method == "POST" && e.path == "/auth/login")
        .expect("应找到 /auth/login POST");
    assert_eq!(login.tag, "auth");
    assert_eq!(login.operation.operation_id.as_deref(), Some("auth_login"));
    assert_eq!(login.operation.summary.as_deref(), Some("用户登录"));

    let list = spec
        .endpoints
        .iter()
        .find(|e| e.method == "GET" && e.path == "/message/list")
        .expect("应找到 /message/list GET");
    // namespace 框架生成的端点无 operationId
    assert!(list.operation.operation_id.is_none());
    assert_eq!(list.tag, "message");
}

#[test]
fn 参数_请求体_响应_解析() {
    let spec = parse_fixture();
    let list = spec
        .endpoints
        .iter()
        .find(|e| e.method == "GET" && e.path == "/message/list")
        .unwrap();
    let p = &list.operation.parameters[0];
    assert_eq!(p.name, "conversation_id");
    assert_eq!(p.location, "query");
    assert!(p.required);
    let SchemaValue::Primitive(prim) = p.schema.as_ref().unwrap() else {
        panic!("参数 schema 应为 Primitive");
    };
    assert_eq!(prim.type_names, vec!["integer"]);
    assert_eq!(prim.format.as_deref(), Some("int64"));

    // 响应：/message/list 的 200 → array 嵌套 $ref
    let resp = list.operation.responses.get("200").expect("应有 200 响应");
    assert_eq!(resp.description.as_deref(), Some("消息列表"));
    let (ct, schema) = &resp.content[0];
    assert_eq!(ct, "application/json");
    let SchemaValue::Array(arr) = schema else {
        panic!("响应 schema 应为 Array");
    };
    assert!(matches!(arr.items.as_deref(), Some(SchemaValue::Ref(r)) if r == "#/components/schemas/MessageDTO"));

    // 请求体：/auth/login 的 requestBody required + $ref schema
    let login = spec
        .endpoints
        .iter()
        .find(|e| e.method == "POST" && e.path == "/auth/login")
        .unwrap();
    let rb = login.operation.request_body.as_ref().expect("应有请求体");
    assert!(rb.required);
    assert!(matches!(&rb.content[0].1, SchemaValue::Ref(r) if r == "#/components/schemas/LoginRequest"));
}

#[test]
fn 空对象schema_解析为Object兜底() {
    let spec = parse_fixture();
    let create = spec
        .endpoints
        .iter()
        .find(|e| e.method == "POST" && e.path == "/message/create")
        .unwrap();
    let rb = create.operation.request_body.as_ref().unwrap();
    let SchemaValue::Object(obj) = &rb.content[0].1 else {
        panic!("请求体 schema 应为 Object");
    };
    // properties.meta 是空对象 {} → Object（any 兜底）
    let meta = obj
        .properties
        .iter()
        .find(|(k, _)| k == "meta")
        .map(|(_, v)| v)
        .expect("应有 meta 属性");
    assert!(matches!(meta, SchemaValue::Object(o) if o.properties.is_empty()));
    assert_eq!(obj.required, vec!["content"]);
}

#[test]
fn type数组_可空字段解析为Primitive多类型名() {
    let spec = parse_fixture();
    let message = spec.schemas.get("MessageDTO").expect("应有 MessageDTO");
    let SchemaValue::Object(obj) = message else {
        panic!("MessageDTO 应为 Object");
    };
    let (_, content) = obj
        .properties
        .iter()
        .find(|(k, _)| k == "content")
        .expect("应有 content 属性");
    let SchemaValue::Primitive(prim) = content else {
        panic!("content 应为 Primitive");
    };
    // utoipa 对 Option<String> 输出 type: [string, 'null']
    assert_eq!(prim.type_names, vec!["string", "null"]);
}

#[test]
fn ref兄弟字段_仍判别为Ref() {
    let spec = parse_fixture();
    let login = spec
        .endpoints
        .iter()
        .find(|e| e.method == "POST" && e.path == "/auth/login")
        .unwrap();
    let rb = login.operation.request_body.as_ref().unwrap();
    // $ref 带 description 兄弟字段 → 仍应判别为 Ref
    assert!(matches!(&rb.content[0].1, SchemaValue::Ref(r) if r == "#/components/schemas/LoginRequest"));
}

#[test]
fn 未知字段忽略_附加属性与默认值保留() {
    let spec = parse_fixture();
    // additionalProperties: false 保留（宽松：原样）
    let extra = spec.schemas.get("ExtraDTO").unwrap();
    let SchemaValue::Object(obj) = extra else {
        panic!("ExtraDTO 应为 Object");
    };
    assert!(obj.additional_properties.is_some());
    // default: 0 保留
    let (_, count) = obj
        .properties
        .iter()
        .find(|(k, _)| k == "count")
        .unwrap();
    let SchemaValue::Primitive(prim) = count else {
        panic!("count 应为 Primitive");
    };
    assert_eq!(prim.default.as_ref().and_then(|d| d.as_i64()), Some(0));
}

#[test]
fn x_auth与security_抽取() {
    let spec = parse_fixture();
    let create = spec
        .endpoints
        .iter()
        .find(|e| e.method == "POST" && e.path == "/message/create")
        .unwrap();
    assert_eq!(create.operation.x_auth.as_deref(), Some("admin"));
    let security = create.operation.security.as_ref().expect("应有 security");
    assert_eq!(security.len(), 1);
    assert!(security[0].contains_key("bearer_jwt"));

    // 无标注端点 → x_auth None
    let list = spec
        .endpoints
        .iter()
        .find(|e| e.method == "GET" && e.path == "/message/list")
        .unwrap();
    assert!(list.operation.x_auth.is_none());
    assert!(list.operation.security.is_none());
}

#[test]
fn 文件缺失_报错并提示先执行gen_doc() {
    let err = crate::mcp_server::spec::loader::load_spec("/__no_such_facai_dir__/openapi.yaml")
        .expect_err("文件不存在应报错");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("fac gen-doc"),
        "报错应提示先执行 fac gen-doc，实际：{msg}"
    );
    assert!(msg.contains("未找到 openapi.yaml"), "实际：{msg}");
}

#[test]
fn yaml语法错误_报错提示() {
    // 解析失败场景：写临时文件后 load_spec
    let path = std::env::temp_dir().join("facai_mcp_doc_bad_spec.yaml");
    std::fs::write(&path, "openapi: [unclosed").expect("写临时文件失败");
    let err = crate::mcp_server::spec::loader::load_spec(path.to_str().unwrap())
        .expect_err("非法 YAML 应报错");
    let msg = format!("{err:#}");
    assert!(msg.contains("解析失败"), "实际：{msg}");
    let _ = std::fs::remove_file(&path);
}
