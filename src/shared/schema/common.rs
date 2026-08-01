use utoipa::ToSchema;

/// 分页参数
#[derive(Debug, Clone, ToSchema)]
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
#[derive(Debug, Clone, serde::Serialize, ToSchema)]
pub struct PaginatedResult<T> {
    pub items: T,
    pub total: u64,
    pub page: u64,
    pub per_page: u64,
    pub total_pages: u64,
}
