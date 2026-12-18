//! 单元测试入口。
//!
//! 仅负责按功能点登记子模块，测试用例见各子文件：
//! - [`config`]：`shared/config` 模块（配置校验、url 编码）。
//! - [`base`]：`shared/models/base` 模块（雪花 ID、时间戳）。
//! - [`pagination`]：`shared/schema/common` 模块（分页边界、offset）。
//! - [`soft_delete`]：软删 trait（`SoftDeletableEntity` / `SoftDeleteActiveModel`）+ `FilterItem` 构造。
//! - [`migration`]：`migration` 模块（索引命名、关联声明完整性）。
//! - [`endpoint`]：`gateway::handler::endpoint` 模块（body 反序列化、path 提取）。
//! - [`namespace`]：`gateway::handler::namespace` 模块（路径参数提取、类型判断）。
//! - [`logger`]：`shared/logger` 模块（日志路径裁剪）。
//! - [`user_role`]：`UserRole` 枚举（DB 字符串转换、serde snake_case）。
//! - [`user_admin_scope`]：管理面用户过滤项折算（租户与角色隔离，ADR-066）。
//! - [`user_kind`]：`UserKind` 身份来源枚举（DB 字符串转换、与 `UserRole` 正交，ADR-058 / plan 057-058）。
//! - [`identity`]：外部身份影子账号（用户名构造 / 标识规范化 / 哨兵密码值，ADR-058 / plan 057-058）。
//! - [`agent_core`]：`agent` 核心数据结构（ContentBlock / Message / Tool trait）。
//! - [`artifact_path`]：产物路径工具（shared/schema/artifact.rs——相对/绝对/越界/白名单/workspace_relative_path）。
//! - [`media`]：gateway media 路由纯逻辑（mime_of 扩展名 → MIME 映射）。
//! - [`tool_registry`]：`ToolRegistry` 工具注册中心（注册/查找/覆盖/规格）。
//! - [`hook_engine`]：Hook 引擎（决策合并/死循环检测/拦截点过滤）。
//! - [`session`]：Session 管理（预算追踪/会话状态/工具上下文）。
//! - [`agent_store`]：ConversationContext 工具函数（角色映射/字符串截断/JSON 截断）。
//! - [`provider`]：Provider trait（StopReason/ProviderResponse/cost）。
//! - [`loop_engine`]：LoopEngine 状态机（EndTurn/ToolUse/预算耗尽/Hook 拦截）。
//! - [`script_runtime`]：脚本运行时（DependencyAllowlist/ScriptValidator/ScriptTool）。
//! - [`python_tool`]：Python 脚本运行时（PythonValidator / PythonScriptPolicy / resolve_script_path，ADR-041）。
//! - [`builtin_tools`]：内置工具集（ReadFileTool/WriteFileTool/HttpRequestTool/WebFetchTool/FinishTool 等）。
//! - [`agent_repl`]：AgentSession（agent/repl 模块，多轮对话 / 挂起流程 / 工具清单）。
//! - [`repl_stream`]：REPL 流式事件渲染（cli/repl.rs 的 render_stream_event）。
//! - [`agui_schema`]：AG-UI wire 类型（shared/schema/agui.rs 序列化/信封）。
//! - [`agui_sink`]：AG-UI 翻译层（stream_sink.rs 的 RunState::on_event）。
//! - [`skill`]：skill 扩展层（共享类型 / frontmatter 解析 / 目录扫描 / SkillManager / activate_skill）。
//! - [`mcp`]：MCP 扩展层（schema 序列化 / 类型转换）。
//! - [`mcp_store`]：MCP store 密钥加解密（AES-256-GCM 往返 / 边界条件）。
//! - [`mcp_doc`]：Doc MCP 服务纯逻辑（spec 解析 / 端点检索 / schema 展开 / host 策略，计划 21）。
//! - [`spec_auth`]：gateway gen-doc 鉴权元数据（annotate_auth / classify_path，计划 21 步骤 7）。
//! - [`snowflake_serde`]：雪花 ID 序列化为 string（ADR-015，响应 DTO ID 字段类型）。
//! - [`cancel`]：RunCancel 协作式停止协调器（ADR-025，令牌语义 / watcher 生命周期）。
//! - [`migration_agent_def`]：agent 定义迁移登记完整性（ADR-031，plan 22 步骤 1）。
//! - [`agentdef`]：agentdef 装配（Visibility 往返 / materialize_skills 沙箱拷贝 / resolve_def 活体查询）。
//! - [`agent_runtime_cfg`]：resolve_runtime_cfg 装配决策（模型优先级 / 归属降级 / 空 model 强约束，plan 23 步骤 3）。
//! - [`rsa_crypto`]：shared/auth RSA-OAEP 非对称加密（加解密往返 / 随机性 / 错误密钥，plan 24 步骤 1）。
//! - [`llm_endpoint`]：运行时端点装配 endpoint_from_env（env 齐备 / 缺失 panic，plan 24 步骤 2）。
//! - [`skill_handler`]：gateway skill handler 纯逻辑（name/信任级/可见性校验、allowed_tools 归一、zip 预览解析，ADR-040）。
//! - [`resource_scope`]：资源归属作用域折算（`AuthScopes` → `FilterItem`，ADR-059 / plan 59）。
//! - [`router_assembly`]：路由装配参数化（Namespace 选取 / 端点白名单 / 开关取值，ADR-057 决策 6）。
//! - [`open_router`]：开放子集路由清单与开放面 spec（8 端点严格比对，ADR-057 决策 3 / 4）。
//! - [`tenant_key`]：租户 key 材料生成 / 解析 / 哈希比较 / 可用性判定（ADR-057 决策 1 / 14 / 15）。
//! - [`app_key`]：`/app-key` 管理面纯逻辑（租户归属判定 / DTO 不泄露 secret，ADR-057 决策 13 / 16）。
//! - [`view_route_meta`]：声明式 View 的路由元数据（`route_path` / `route_method` 两观察面同值，ADR-057 决策 4）。
//! - [`snowflake_node`]：按进程角色偏移雪花 `node_id`（Worker `+8` / OpenGateway `+16` 两两不等，ADR-050 / ADR-057 决策 11）。

pub mod agent_core;
pub mod agent_repl;
pub mod agui_schema;
pub mod agui_sink;
pub mod artifact_path;
pub mod artifact_processor;
pub mod media;
pub mod base;
pub mod config;
pub mod endpoint;
pub mod namespace;
pub mod logger;
pub mod mcp_doc;
pub mod migration;
pub mod pagination;
pub mod soft_delete;
pub mod spec_auth;
pub mod tool_registry;
pub mod hook_engine;
pub mod json_extractor;
pub mod kb_test;
pub mod session;
pub mod context;
pub mod agent_store;
pub mod provider;
pub mod loop_engine;
pub mod script_runtime;
pub mod python_tool;
pub mod builtin_tools;
pub mod web_structure;
pub mod markdown;
pub mod web_search;
pub mod stream_event;
pub mod redis_publisher;
pub mod resource_scope;
pub mod router_assembly;
pub mod open_router;
pub mod tenant_key;
pub mod app_key;
pub mod view_route_meta;
pub mod snowflake_node;
pub mod turn_stream;
pub mod repl_stream;
pub mod identity;
pub mod user_role;
pub mod user_admin_scope;
pub mod user_kind;
pub mod db_reader;
pub mod jwt_auth;
pub mod role_auth;
pub mod skill;
pub mod skill_script;
pub mod skill_import;
pub mod mcp;
pub mod mcp_store;
pub mod agentdef;
pub mod agent_runtime_cfg;
pub mod policy;
pub mod migration_agent_def;
pub mod chat_handler;
pub mod sse_bridge;
pub mod worker_job;
pub mod snowflake_serde;
pub mod title;
pub mod cancel;
pub mod rsa_crypto;
pub mod llm_endpoint;
pub mod skill_handler;
pub mod mcp_transport;
pub mod mcp_probe;
pub mod mcp_sse_event;
pub mod mcp_cli_transport;
pub mod mcp_assembly;
pub mod interaction_log;
