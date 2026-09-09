//! Agent 运行时 Entity 定义。
//!
//! `agent_tool_executions` 表存储结构化的工具执行审计记录，
//! 支持按 conversation 回放完整执行轨迹、按工具统计成功率、按耗时分析瓶颈。
//! `agent_run_snapshots` 表存储每 conversation 的最新 run 快照，
//! 是事务性 checkpoint（演进重构步骤 1）的落盘点。
//! `agent_resume_decisions` 表存储挂起恢复决策（演进重构步骤 5），
//! 供 HITL 恢复流程（resume）按 tool_use_id 消费。

/// 工具执行审计表
pub mod tool_execution {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_tool_executions", {
        conversation_id: i64,
        /// 所属批次（1 起；0 = 旧数据未划分）
        batch: i32,
        /// 所属轮次（batch 内相对轮次）
        turn: i32,
        tool_name: String,
        tool_use_id: Option<String>,
        args: Option<Json>,
        result_summary: Option<String>,
        is_error: bool,
        denied_by_hook: Option<String>,
        duration_ms: Option<i64>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::chat::conversation::Entity",
            from = "Column::ConversationId",
            to = "crate::shared::models::chat::conversation::Column::Id"
        )]
        Conversation,
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

/// 挂起恢复决策表——HITL 恢复流程（演进重构步骤 5）消费
///
/// 每条决策对应一个挂起的工具调用（`tool_use_id`），
/// `action` 为 resume / cancel，`mode` 为 replay / use_result / pass_to_tool，
/// `value` 为 use_result 时的决策结果内容。
pub mod resume_decision {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_resume_decisions", {
        conversation_id: i64,
        tool_use_id: String,
        action: String,
        mode: String,
        value: Option<Json>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::chat::conversation::Entity",
            from = "Column::ConversationId",
            to = "crate::shared::models::chat::conversation::Column::Id"
        )]
        Conversation,
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

/// run 快照表——每 conversation 一份最新 run 快照（事务性 checkpoint 落盘点）
///
/// `status` / `turn` / `cost_usd` 记录执行现场，崩溃恢复时据此还原 Budget；
/// `state` 为扩展状态（挂起调用清单等，演进重构步骤 4 使用）。
pub mod run_snapshot {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_run_snapshots", {
        conversation_id: i64,
        status: String,
        /// 当前批次（1 起；0 = 旧快照）
        batch: i32,
        /// batch 内相对轮次
        turn: i32,
        /// 会话级累计轮次（恢复 Budget.total_turns）
        total_turns: i32,
        cost_usd: f64,
        state: Option<Json>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::chat::conversation::Entity",
            from = "Column::ConversationId",
            to = "crate::shared::models::chat::conversation::Column::Id"
        )]
        Conversation,
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

/// 多租户技能元数据表（plan 08 步骤 7）
///
/// 记录技能的 catalog 元数据与启用状态；技能资源文件落在沙箱文件系统
/// （`base_dir` 指向资源根目录），DB 只存元数据。
/// `tenant_id = 0` 表示平台级（内置/远程安装的公共技能）。
pub mod agent_skill {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_skills", {
        name: String,
        description: String,
        /// 技能资源根目录绝对路径（SKILL.md 位于 base_dir/SKILL.md）
        base_dir: String,
        /// 来源：builtin / tenant / remote
        source: String,
        /// 信任级：high / medium / low
        trust_level: String,
        version: String,
        author: String,
        enabled: bool,
        /// 个人 owner（ADR-031）：0 = 平台虚拟用户 0（系统保留）
        owner_user_id: i64,
        /// 可见性（ADR-031，枚举 snake_case）：private | tenant | global（global 仅 skill 可用）
        visibility: String,
        /// 激活期间允许使用的工具白名单（JSON 字符串数组；NULL = 未声明，按默认策略）
        allowed_tools: Option<Json>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

/// 多租户 MCP server 元数据表（plan 09 步骤 2）
///
/// 记录 MCP server 的连接信息、认证方式与运行态；`auth_secret` 加密存储。
/// `tenant_id = 0` 表示平台级（平台运维注册全局 server）。
pub mod agent_mcp_server {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_mcp_servers", {
        name: String,
        description: String,
        /// Streamable HTTP 端点 URL
        endpoint: String,
        /// 传输形式：auto / streamable_http / sse（三态，schema 层 McpTransport 枚举）
        transport: String,
        /// 认证方式：none / bearer / api_key
        auth_type: String,
        /// 加密后的密钥密文（无认证为 NULL）
        auth_secret: Option<String>,
        enabled: bool,
        /// 运行态：unknown / connected / failed
        status: String,
        last_error: Option<String>,
        last_synced_at: Option<i64>,
        /// 握手拉取的工具清单缓存（JSONB 数组：McpToolInfo；未同步为 NULL）
        tools: Option<Json>,
        /// 个人 owner（ADR-031）：0 = 平台虚拟用户 0（系统保留）
        owner_user_id: i64,
        /// 可见性（ADR-031，枚举 snake_case）：private | tenant（mcp 不上市场，无 global）
        visibility: String,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

/// agent run 任务队列表（Gateway chat 端点 → PG 队列）
///
/// Gateway 将 POST /chat 请求映射为一行 job 写入此表，
/// 独立 Worker 进程消费 pending job 执行 LoopEngine 并通过 Redis pub/sub 发布 AG-UI 事件。
/// `job_type` 为 run / resume，决定消费侧走 run_loop 还是 resume_loop。
pub mod run_job {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_run_jobs", {
        conversation_id: i64,
        user_id: i64,
        /// 任务类型：run / resume
        job_type: String,
        /// run 模式：用户输入文本
        input_text: Option<String>,
        /// resume 模式：恢复决策载荷
        resume_payload: Option<Json>,
        /// 客户端传入的 runId 提示（agent 实际 runId 由 sink 分配）
        run_id_hint: Option<String>,
        /// 扩展透传字段（forwardedProps / tools / context 等，原样存储）
        extra: Option<Json>,
        /// 队列状态：pending / claimed / completed / failed
        status: String,
        error_message: Option<String>,
        claimed_at: Option<i64>,
        completed_at: Option<i64>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::chat::conversation::Entity",
            from = "Column::ConversationId",
            to = "crate::shared::models::chat::conversation::Column::Id"
        )]
        Conversation,
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

/// skill 导入任务队列表（Gateway 接收 zip → PG 队列）
///
/// Gateway 将 POST /skill/upload 收到的 zip 落盘后写入一行 job（status=pending），
/// 独立 Worker 进程消费：解压 → 校验 → 写入 {skills_dir}/{name}/ 并插 agent_skills，
/// 最终标记 completed（带结果）或 failed（带错误）。前端通过 GET /skill/import/{id} 轮询。
pub mod skill_import_job {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("skill_import_jobs", {
        /// 发起用户（owner）
        user_id: i64,
        /// 队列状态：pending / claimed / completed / failed
        status: String,
        /// 原始 zip 文件名
        filename: String,
        /// 落盘 zip 绝对路径（worker 消费用）
        staging_zip_path: String,
        /// 前端可选的 description 覆盖（worker 落库时优先使用）
        description: Option<String>,
        /// 成功结果：skill name
        skill_name: Option<String>,
        /// 成功结果：解压写入的文件数
        file_count: Option<i64>,
        /// 失败结果：错误信息
        error_message: Option<String>,
        claimed_at: Option<i64>,
        completed_at: Option<i64>,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

/// 多租户产物拦截规则表（plan 10）
///
/// 记录 ArtifactSink 的 DSL 匹配规则；agent 启动时按 tenant_id 加载一次。
/// `match_args` 存储为 JSONB，包含需精确匹配的 args 键值对。
pub mod agent_artifact_rule {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_artifact_rules", {
        /// 匹配的工具名称
        match_tool_name: String,
        /// 匹配的 args 键值对（JSONB）
        match_args: Json,
        /// 自定义事件 type 前缀
        event_prefix: String,
        /// 流式输出字段名（可空）
        stream_field: Option<String>,
        enabled: bool,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

/// agent 定义表（ADR-031：用户自定义 agent 的资源资产载体）
///
/// 归档 `custom_system_prompt`（指导主体段）、模型与预算旋钮。
/// 不与可见性绑定——agent 是个人自用资产，可见性语义只作用于 skill/mcp 这类可被关联/市场的资源。
pub mod agent_def {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_defs", {
        /// 个人 owner（ADR-031）：0 = 平台虚拟用户 0（系统保留）
        owner_user_id: i64,
        name: String,
        description: String,
        /// custom_system_prompt（指导主体段，注入完整 system_prompt 最末段）
        system_prompt: String,
        /// 绑定的 model_id（ADR-033 决策 5；绑定 agent 时必填非空）
        model_id: i64,
        /// 预算：轮次上限（0 = 无限制）
        max_turns: i32,
        /// 预算：成本上限（美元，0 = 无限制）
        max_cost_usd: f64,
        enabled: bool,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

/// agent ↔ skill 绑定表（ADR-031）
///
/// 装配取"仅 agent 绑定的集合"；skill 与租户解耦，可市场订阅其他 owner/tenant 发布的 skill。
pub mod agent_skill_binding {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_skill_bindings", {
        /// FK → agent_defs.id
        agent_id: i64,
        /// FK → agent_skills.id
        skill_id: i64,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}

/// agent ↔ mcp server 绑定表（ADR-031）
///
/// mcp 仅本租户可绑定、不上市场（可见性无 global）。
pub mod agent_mcp_binding {
    use crate::shared::models::base::entity_base_with_tenant;

    entity_base_with_tenant!("agent_mcp_bindings", {
        /// FK → agent_defs.id
        agent_id: i64,
        /// FK → agent_mcp_servers.id
        mcp_server_id: i64,
    });

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "crate::shared::models::system::tenant::Entity",
            from = "Column::TenantId",
            to = "crate::shared::models::system::tenant::Column::Id"
        )]
        Tenant,
    }
}
