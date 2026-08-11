//! `shared/schema::common` 模块单元测试。
//!
//! 聚焦分页逻辑的边界处理：
//! - `Pagination::new`：page 下限 1、per_page 下限 1 上限 200 的 clamp
//! - `offset()`：page × per_page 的偏移计算

use crate::shared::schema::common::{FilterFunc, FilterItem, FilterValue, Pagination};

#[test]
fn 分页_正常值原样保留() {
    let p = Pagination::new(3, 20);
    assert_eq!(p.page, 3);
    assert_eq!(p.per_page, 20);
}

#[test]
fn 分页_page为零时回退为1() {
    let p = Pagination::new(0, 20);
    assert_eq!(p.page, 1);
}

#[test]
fn 分页_per_page为零时回退为1() {
    let p = Pagination::new(1, 0);
    assert_eq!(p.per_page, 1);
}

#[test]
fn 分页_per_page超过200时截断为200() {
    let p = Pagination::new(1, 999);
    assert_eq!(p.per_page, 200);
}

#[test]
fn 分页_per_page恰好为200时保留() {
    let p = Pagination::new(1, 200);
    assert_eq!(p.per_page, 200);
}

#[test]
fn 分页_page和per_page同时为零() {
    let p = Pagination::new(0, 0);
    assert_eq!(p.page, 1);
    assert_eq!(p.per_page, 1);
}

#[test]
fn offset_第一页偏移为零() {
    let p = Pagination::new(1, 20);
    assert_eq!(p.offset(), 0);
}

#[test]
fn offset_第二页偏移为per_page() {
    let p = Pagination::new(2, 20);
    assert_eq!(p.offset(), 20);
}

#[test]
fn offset_第十页偏移计算() {
    let p = Pagination::new(10, 15);
    assert_eq!(p.offset(), 135); // (10-1) * 15
}

#[test]
fn offset_per_page为1时精确偏移() {
    let p = Pagination::new(100, 1);
    assert_eq!(p.offset(), 99);
}

// ── FilterItem::eq_query 智能类型推断 ─────────────────────

#[test]
fn eq_query_纯数字字符串推断为int() {
    let item = FilterItem::eq_query("user_id", "123456789");
    assert_eq!(item.field, "user_id");
    assert_eq!(item.func, FilterFunc::EQ);
    assert!(matches!(item.value, Some(FilterValue::Int(123456789))));
}

#[test]
fn eq_query_负数推断为int() {
    let item = FilterItem::eq_query("offset", "-5");
    assert!(matches!(item.value, Some(FilterValue::Int(-5))));
}

#[test]
fn eq_query_浮点数推断为float() {
    let item = FilterItem::eq_query("cost_usd", "3.14");
    assert!(matches!(item.value, Some(FilterValue::Float(_))));
}

#[test]
fn eq_query_布尔值推断为bool() {
    let item = FilterItem::eq_query("enabled", "true");
    assert!(matches!(item.value, Some(FilterValue::Bool(true))));
}

#[test]
fn eq_query_普通字符串保持string() {
    let item = FilterItem::eq_query("status", "active");
    assert!(matches!(item.value, Some(FilterValue::String(ref s)) if s == "active"));
}
