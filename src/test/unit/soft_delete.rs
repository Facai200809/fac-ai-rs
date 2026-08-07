//! 软删基础设施 + 过滤类型单元测试。
//!
//! 聚焦：
//! - `SoftDeletableEntity::deleted_at_column`：宏生成的 impl 返回正确列
//! - `SoftDeleteActiveModel::set_deleted_at`：设置后字段从 Unchanged 变为 Set
//! - `FilterItem` 便捷构造方法正确性

use sea_orm::ActiveValue;

use crate::shared::db::{SoftDeletableEntity, SoftDeleteActiveModel};
use crate::shared::models::chat::{conversation, message};
use crate::shared::schema::common::{FilterFunc, FilterItem, FilterValue};

// ── SoftDeletableEntity ──

#[test]
fn message_entity_实现了软删entity约束() {
    // 类型级别验证：宏生成的 Entity 实现了 SoftDeletableEntity
    let _col = <message::Entity as SoftDeletableEntity>::deleted_at_column();
    // 只要编译通过且不 panic 即可
}

#[test]
fn conversation_entity_实现了软删entity约束() {
    let _col = <conversation::Entity as SoftDeletableEntity>::deleted_at_column();
}

// ── SoftDeleteActiveModel ──

#[test]
fn set_deleted_at_将字段从unchanged变为set() {
    let model = message::Model {
        id: 1,
        tenant_id: 0,
        conversation_id: 1,
        role: "user".into(),
        content: "hello".into(),
        token_count: None,
        batch: None,
        turn: None,
        created_at: 1000,
        updated_at: 1000,
        deleted_at: None,
    };

    let mut active: message::ActiveModel = model.into();
    // 初始状态：from Model 转换后所有字段为 Unchanged
    assert!(matches!(active.deleted_at, ActiveValue::Unchanged(_)));

    active.set_deleted_at(99999);
    // 设置后应为 Set
    assert!(matches!(active.deleted_at, ActiveValue::Set(_)));
}

#[test]
fn set_deleted_at_连续设置取最后一次() {
    let model = message::Model {
        id: 1,
        tenant_id: 0,
        conversation_id: 1,
        role: "user".into(),
        content: "hello".into(),
        token_count: None,
        batch: None,
        turn: None,
        created_at: 1000,
        updated_at: 1000,
        deleted_at: None,
    };

    let mut active: message::ActiveModel = model.into();
    active.set_deleted_at(111);
    active.set_deleted_at(222);

    // 验证最终值是最后一次设置
    assert!(matches!(active.deleted_at, ActiveValue::Set(Some(222))));
}

// ── FilterItem 便捷构造 ──

#[test]
fn filter_item_eq_构造等于条件() {
    let item = FilterItem::eq("conversation_id", 42);
    assert_eq!(item.field, "conversation_id");
    assert!(matches!(item.func, FilterFunc::EQ));
    assert!(matches!(item.value, Some(FilterValue::String(s)) if s == "42"));
}

#[test]
fn filter_item_like_构造模糊匹配条件() {
    let item = FilterItem::like("content", "hello");
    assert_eq!(item.field, "content");
    assert!(matches!(item.func, FilterFunc::LIKE));
    assert!(matches!(item.value, Some(FilterValue::String(s)) if s == "hello"));
}

#[test]
fn filter_item_is_null_构造为空条件() {
    let item = FilterItem::is_null("deleted_at");
    assert_eq!(item.field, "deleted_at");
    assert!(matches!(item.func, FilterFunc::NULL));
    assert!(item.value.is_none());
}

#[test]
fn filter_item_not_null_构造非空条件() {
    let item = FilterItem::not_null("deleted_at");
    assert_eq!(item.field, "deleted_at");
    assert!(matches!(item.func, FilterFunc::NotNull));
    assert!(item.value.is_none());
}
