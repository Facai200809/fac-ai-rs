//! 通用 Schema：分页、过滤、排序。
//!
//! 过滤类型体系（`FilterFunc` / `FilterValue` / `FilterItem` / `ListQuery` / `OrderBy`）
//! 参考 rich-data 项目配置式过滤模式，字段名以字符串传入，由 reader 层通过
//! `Column::from_str()` 运行时解析。

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

// ── 分页 ──

/// 分页参数
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Pagination {
    pub page: u64,
    pub per_page: u64,
}

impl Pagination {
    pub fn new(page: u64, per_page: u64) -> Self {
        Self {
            page: page.max(1),
            per_page: per_page.clamp(1, 200),
        }
    }

    /// 计算 offset
    pub fn offset(&self) -> u64 {
        (self.page - 1) * self.per_page
    }
}

/// 分页查询结果
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PaginatedResult<T> {
    pub items: T,
    pub total: u64,
    pub page: u64,
    pub per_page: u64,
    pub total_pages: u64,
}

// ── 过滤 ──

/// 过滤操作符
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FilterFunc {
    /// 等于
    EQ,
    /// 不等于
    NE,
    /// 大于
    GT,
    /// 大于等于
    GTE,
    /// 小于
    LT,
    /// 小于等于
    LTE,
    /// 模糊匹配（自动包裹 %）
    LIKE,
    /// 为空
    NULL,
    /// 非空
    NotNull,
    /// 在集合中
    IN,
}

/// 过滤值（运行时多类型）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FilterValue {
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    List(Vec<String>),
}

/// 单个过滤条件
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilterItem {
    /// 字段名（对应 Entity Column 的 snake_case 名称）
    pub field: String,
    /// 过滤操作符
    pub func: FilterFunc,
    /// 过滤值（NULL / NotNull 时为 None）
    pub value: Option<FilterValue>,
}

impl FilterItem {
    /// 构造等于条件
    pub fn eq<T: ToString>(field: &str, value: T) -> Self {
        Self {
            field: field.to_string(),
            func: FilterFunc::EQ,
            value: Some(FilterValue::String(value.to_string())),
        }
    }

    /// 构造模糊匹配条件
    pub fn like(field: &str, value: &str) -> Self {
        Self {
            field: field.to_string(),
            func: FilterFunc::LIKE,
            value: Some(FilterValue::String(value.to_string())),
        }
    }

    /// 构造为空条件
    pub fn is_null(field: &str) -> Self {
        Self {
            field: field.to_string(),
            func: FilterFunc::NULL,
            value: None,
        }
    }

    /// 构造非空条件
    pub fn not_null(field: &str) -> Self {
        Self {
            field: field.to_string(),
            func: FilterFunc::NotNull,
            value: None,
        }
    }
}

// ── 排序 ──

/// 排序条件
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderBy {
    /// 字段名
    pub field: String,
    /// 是否降序
    pub desc: bool,
}

impl OrderBy {
    /// 构造升序排序
    pub fn asc(field: &str) -> Self {
        Self {
            field: field.to_string(),
            desc: false,
        }
    }

    /// 构造降序排序
    pub fn desc(field: &str) -> Self {
        Self {
            field: field.to_string(),
            desc: true,
        }
    }
}

// ── 统一查询参数 ──

/// 分页查询统一参数（filters + pagination + order_by）
///
/// 由 reader 层的 `list` 函数消费，配合 `FilterBuilder` trait 驱动 sea-orm 查询。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListQuery {
    /// 分页参数
    pub pagination: Pagination,
    /// 过滤条件列表
    pub filters: Vec<FilterItem>,
    /// 排序条件列表
    pub order_by: Vec<OrderBy>,
}
