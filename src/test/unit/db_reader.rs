//! `shared::db::reader` 模块测试——FilterBuilder 查询构造逻辑。
//!
//! FilterBuilder 在 `sea_orm::Select<E>` 上构造查询条件，**不执行 DB**（纯构造期逻辑），
//! 可用真实 Entity 直接验证：字段名解析 / 操作符映射 / 错误传播。
//! `one` / `all` / `list` 依赖活体 DB，不在本文件覆盖（属 tmp 集成范围）。

use sea_orm::EntityTrait;

use crate::shared::db::reader::FilterBuilder;
use crate::shared::models::chat::conversation;
use crate::shared::schema::common::{FilterFunc, FilterItem, OrderBy};

// ── apply_filters ──

#[test]
fn apply_filters_EQ条件构造成功() {
    let select = conversation::Entity::find();
    let filtered = select
        .apply_filters(&[FilterItem::eq("status", "active")])
        .expect("合法字段 EQ 条件应构造成功");
    let _ = filtered;
}

#[test]
fn apply_filters_NULL条件构造成功() {
    let select = conversation::Entity::find();
    let filtered = select
        .apply_filters(&[FilterItem::is_null("deleted_at")])
        .expect("合法字段 NULL 条件应构造成功");
    let _ = filtered;
}

#[test]
fn apply_filters_多条件组合构造成功() {
    let select = conversation::Entity::find();
    let filtered = select
        .apply_filters(&[
            FilterItem::eq("user_id", "1"),
            FilterItem::not_null("title"),
            FilterItem::like("title", "任务"),
        ])
        .expect("多条件组合应构造成功");
    let _ = filtered;
}

#[test]
fn apply_filters_非法字段名报错() {
    let select = conversation::Entity::find();
    let err = select
        .apply_filters(&[FilterItem::eq("not_a_column", "x")])
        .expect_err("非法字段名应报错");
    assert!(
        err.to_string().contains("无效的过滤字段"),
        "应报字段解析错误，实际：{err}"
    );
}

#[test]
fn apply_filters_EQ缺值报错() {
    let select = conversation::Entity::find();
    let err = select
        .apply_filters(&[FilterItem {
            field: "status".into(),
            func: FilterFunc::EQ,
            value: None,
        }])
        .expect_err("EQ 缺值应报错");
    assert!(
        err.to_string().contains("非空值"),
        "应提示需要非空值，实际：{err}"
    );
}

// ── apply_orders ──

#[test]
fn apply_orders_升降序组合构造成功() {
    let select = conversation::Entity::find();
    let ordered = select
        .apply_orders(&[OrderBy::desc("created_at"), OrderBy::asc("id")])
        .expect("合法排序字段应构造成功");
    let _ = ordered;
}

#[test]
fn apply_orders_非法字段名报错() {
    let select = conversation::Entity::find();
    let err = select
        .apply_orders(&[OrderBy::desc("bad_col")])
        .expect_err("非法排序字段应报错");
    assert!(
        err.to_string().contains("无效的排序字段"),
        "应报排序字段解析错误，实际：{err}"
    );
}
