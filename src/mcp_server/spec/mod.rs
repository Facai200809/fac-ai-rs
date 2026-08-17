//! openapi.yaml 的宽松解析与查询模型（mcp_server 私有，不进入 shared）。
//!
//! - [`model`]：宽松数据模型（SpecDoc / Operation / SchemaValue…），未知字段忽略、字段可缺省。
//! - [`loader`]：读文件 → serde_yml 解析 → [`SpecDoc`]（解析失败报错并提示先 `fac gen-doc`）。
//! - [`index`]：端点查询索引（list_endpoints / get_endpoint 检索）。
//! - [`schema_query`]：component schema 按名解析 + `$ref` 递归展开（循环 / 深度保护）。

pub mod index;
pub mod loader;
pub mod model;
pub mod schema_query;

pub use loader::load_spec;
pub use model::{EndpointEntry, Operation, SchemaValue, SpecDoc};
