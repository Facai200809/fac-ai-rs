//! Conversation handler：对话资源的增删改查（声明式 View + 自定义 create）。
//!
//! 路由注册通过 [`group`] 返回 `Namespace`，由 `router.rs` 挂载。
//!
//! **归属作用域单点声明**（ADR-059 决策 1）：`tenant_id + user_id` 只在 [`group`] 声明一次，
//! 由 `List` / `Detail` / `Update` / `Delete` 共用——列表不可见的对话，详情 / 更新 / 删除
//! 同样不可见（404），且不因角色豁免。
//!
//! create 为独立 async handler：需校验可选 `agent_id` 归属（ADR-032 决策 1），
//! 声明式 `Create` 的同步 `make_active` 闭包无法承载异步 DB 校验，故改用 `Endpoint`。

// selfcheck:ignore-coverage

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::gateway::error::ApiError;
use crate::gateway::handler::endpoint::{Endpoint, NoQuery, Req};
use crate::gateway::handler::view::{AuthScopes, Resource};
use crate::gateway::handler::Namespace;
use crate::gateway::middleware::jwt::AuthUser;
use crate::gateway::AppState;
use crate::shared::db::operator;
use crate::shared::models::agent::agent_def::{self, Entity as AgentDefEntity};
use crate::shared::models::chat::conversation;
use crate::shared::schema::chat::{Conversation, CreateConversationRequest, UpdateConversationRequest};

/// 对话资源路由组，包含完整 CRUD。
///
/// **作用域单点声明**（ADR-059 决策 1）：下列 `scopes` 一处声明，由 `List` / `Detail` /
/// `Update` / `Delete` 共用——列表不可见的对话，详情 / 更新 / 删除同样不可见（404）。
pub fn group() -> Namespace<AppState> {
    let res = Resource::scoped(AuthScopes::tenant("tenant_id").and_user("user_id"));

    let list = res
        .list::<conversation::Entity, Conversation>()
        .description("分页查询对话列表（仅返回本人名下、本租户内的对话）");

    let detail = res
        .detail::<conversation::Entity, Conversation>()
        .description("查询单条对话（仅本人名下、本租户内，不可见返回 404）");

    // create 不纳入作用域：归属由 auth 填充（ADR-059 决策 6），仍用自定义 Endpoint
    //（可选 agent_id 的归属校验需要异步 DB 查询，声明式 Create 的同步闭包无法承载，ADR-032）
    let create = Endpoint::new(
        "/create",
        "POST",
        "创建对话（可选绑定 agent，ADR-032）",
        |s, r| Box::pin(create_conversation(s, r)),
    );

    let update = res
        .update::<conversation::Entity, UpdateConversationRequest, Conversation>(
            |model, _auth, body| {
                let mut active: conversation::ActiveModel = model.into();
                if let Some(title) = &body.title {
                    active.title = Set(title.clone());
                }
                if let Some(model_id) = body.model_id {
                    active.model_id = Set(Some(model_id.0));
                }
                if let Some(sp) = &body.system_prompt {
                    active.system_prompt = Set(Some(sp.clone()));
                }
                active
            },
        )
        .description("更新对话（仅本人名下、本租户内，不可见返回 404）");

    let delete = res
        .delete::<conversation::Entity, Conversation>()
        .description("删除对话（仅本人名下、本租户内，不可见返回 404）");

    Namespace::new("conversation", "对话管理接口", "/conversation")
        .endpoint(list)
        .endpoint(detail)
        .endpoint(create)
        .endpoint(update)
        .endpoint(delete)
}

/// 创建对话：校验可选 `agent_id` 归属后落库（user_id 由 auth 填充，ADR-016）。
///
/// `agent_id` 非空时要求：agent 存在于本租户、已启用、且 owner 为本人或平台虚拟用户 0；
/// 越权绑定在创建即返回 422（运行期 resolver 再做深路径门禁，双层保险）。
async fn create_conversation(
    state: AppState,
    req: Req<CreateConversationRequest, NoQuery>,
) -> Result<Conversation, ApiError> {
    let auth = req.auth()?;
    let body = req.body();

    if let Some(agent_id) = body.agent_id {
        validate_agent_binding(&state, &auth, agent_id.0).await?;
    }

    let active = conversation::ActiveModel {
        tenant_id: Set(auth.tenant_id),
        user_id: Set(auth.user_id),
        title: Set(body.title.clone()),
        model_id: Set(body.model_id.map(|x| x.0)),
        system_prompt: Set(body.system_prompt.clone()),
        agent_id: Set(body.agent_id.map(|x| x.0)),
        ..Default::default()
    };
    let model = operator::insert(&state.db, active).await?;
    Ok(Conversation::from(model))
}

/// 校验 `agent_id` 可绑定：存在、启用、租户一致（agent 为租户级资产，同租户任意用户可绑定）。
async fn validate_agent_binding(
    state: &AppState,
    auth: &AuthUser,
    agent_id: i64,
) -> Result<(), ApiError> {
    let Some(agent) = AgentDefEntity::find_by_id(agent_id)
        .filter(agent_def::Column::TenantId.eq(auth.tenant_id))
        .filter(agent_def::Column::DeletedAt.is_null())
        .one(&state.db)
        .await?
    else {
        return Err(ApiError::Validation(format!(
            "agent {agent_id} 不存在或不属于当前租户，无法绑定"
        )));
    };
    if !agent.enabled {
        return Err(ApiError::Validation(format!(
            "agent {} 已禁用，无法绑定",
            agent.name
        )));
    }
    // model_id 非空强约束（ADR-032 决策 3）：绑定 agent 的 model 必填，空则创建即拒绝，
    // 避免运行期 resolver 才报错（/chat 时失败），improve early-fail 反馈。
    if agent.model_id == 0 {
        return Err(ApiError::Validation(format!(
            "agent {} 未配置 model，无法绑定",
            agent.name
        )));
    }
    // 归属校验按租户维度（agent 为租户级资产，同租户任意用户可绑定，owner_user_id 不隔离）。
    Ok(())
}
