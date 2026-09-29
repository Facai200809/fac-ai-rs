//! Memory handler：冷/温/热记忆的增删改查（声明式 View 框架）。
//!
//! 三种记忆区域（cold/warm/hot）共享 `MemoryRecord` DTO，
//! 通过 URL 路径前缀区分（`/memory/cold/...`、`/memory/warm/...`、`/memory/hot/...`）。

// selfcheck:ignore-coverage

use sea_orm::Set;

use crate::gateway::handler::view::{active_from_body_tenant, Create, Resource};
use crate::gateway::handler::Namespace;
use crate::gateway::AppState;
use crate::shared::models::memory::{cold, hot, warm};
use crate::shared::schema::memory::{CreateMemoryRequest, MemoryRecord, UpdateMemoryRequest};

/// 记忆资源路由组，包含冷/温/热三个区域的完整 CRUD。
///
/// **显式声明「无归属作用域」**（ADR-059 决策 4，不是遗漏）：`/memory` 是以
/// `entity_id` / `entity_type` 为锚点的记忆管理接口，归属口径尚未定义
/// （ADR-058 决策 11：外部用户的记忆锚点另议），故三个区域一致地不加归属作用域。
pub fn group() -> Namespace<AppState> {
    let res = Resource::unscoped();

    Namespace::new("memory", "记忆管理接口", "/memory")
        // ── 冷区记忆 ──
        .endpoint(
            res.list::<cold::Entity, MemoryRecord>()
                .path("/cold/list")
                .filters(vec!["entity_id", "entity_type"])
                .description("分页查询冷区记忆"),
        )
        .endpoint(
            res.detail::<cold::Entity, MemoryRecord>()
                .path("/cold/{id}")
                .description("查询单条冷区记忆"),
        )
        .endpoint(
            Create::<cold::Entity, CreateMemoryRequest, MemoryRecord>::new(|_state, auth, body| {
                active_from_body_tenant!(cold, body, auth, { entity_id, entity_type, key, value })
            })
            .path("/cold/create")
            .description("创建冷区记忆"),
        )
        .endpoint(
            res.update::<cold::Entity, UpdateMemoryRequest, MemoryRecord>(|model, _auth, body| {
                let mut active: cold::ActiveModel = model.into();
                if let Some(entity_id) = body.entity_id {
                    active.entity_id = Set(entity_id.0);
                }
                if let Some(entity_type) = &body.entity_type {
                    active.entity_type = Set(entity_type.clone());
                }
                if let Some(key) = &body.key {
                    active.key = Set(key.clone());
                }
                if let Some(value) = &body.value {
                    active.value = Set(value.clone());
                }
                active
            })
            .path("/cold/{id}")
            .description("更新冷区记忆"),
        )
        .endpoint(
            res.delete::<cold::Entity, MemoryRecord>()
                .path("/cold/{id}")
                .description("删除冷区记忆"),
        )
        // ── 温区记忆 ──
        .endpoint(
            res.list::<warm::Entity, MemoryRecord>()
                .path("/warm/list")
                .filters(vec!["entity_id", "entity_type"])
                .description("分页查询温区记忆"),
        )
        .endpoint(
            res.detail::<warm::Entity, MemoryRecord>()
                .path("/warm/{id}")
                .description("查询单条温区记忆"),
        )
        .endpoint(
            Create::<warm::Entity, CreateMemoryRequest, MemoryRecord>::new(|_state, auth, body| {
                active_from_body_tenant!(warm, body, auth, { entity_id, entity_type, key, value })
            })
            .path("/warm/create")
            .description("创建温区记忆"),
        )
        .endpoint(
            res.update::<warm::Entity, UpdateMemoryRequest, MemoryRecord>(|model, _auth, body| {
                let mut active: warm::ActiveModel = model.into();
                if let Some(entity_id) = body.entity_id {
                    active.entity_id = Set(entity_id.0);
                }
                if let Some(entity_type) = &body.entity_type {
                    active.entity_type = Set(entity_type.clone());
                }
                if let Some(key) = &body.key {
                    active.key = Set(key.clone());
                }
                if let Some(value) = &body.value {
                    active.value = Set(value.clone());
                }
                active
            })
            .path("/warm/{id}")
            .description("更新温区记忆"),
        )
        .endpoint(
            res.delete::<warm::Entity, MemoryRecord>()
                .path("/warm/{id}")
                .description("删除温区记忆"),
        )
        // ── 热区记忆 ──
        .endpoint(
            res.list::<hot::Entity, MemoryRecord>()
                .path("/hot/list")
                .filters(vec!["entity_id", "entity_type"])
                .description("分页查询热区记忆"),
        )
        .endpoint(
            res.detail::<hot::Entity, MemoryRecord>()
                .path("/hot/{id}")
                .description("查询单条热区记忆"),
        )
        .endpoint(
            Create::<hot::Entity, CreateMemoryRequest, MemoryRecord>::new(|_state, auth, body| {
                active_from_body_tenant!(hot, body, auth, { entity_id, entity_type, key, value })
            })
            .path("/hot/create")
            .description("创建热区记忆"),
        )
        .endpoint(
            res.update::<hot::Entity, UpdateMemoryRequest, MemoryRecord>(|model, _auth, body| {
                let mut active: hot::ActiveModel = model.into();
                if let Some(entity_id) = body.entity_id {
                    active.entity_id = Set(entity_id.0);
                }
                if let Some(entity_type) = &body.entity_type {
                    active.entity_type = Set(entity_type.clone());
                }
                if let Some(key) = &body.key {
                    active.key = Set(key.clone());
                }
                if let Some(value) = &body.value {
                    active.value = Set(value.clone());
                }
                active
            })
            .path("/hot/{id}")
            .description("更新热区记忆"),
        )
        .endpoint(
            res.delete::<hot::Entity, MemoryRecord>()
                .path("/hot/{id}")
                .description("删除热区记忆"),
        )
}
