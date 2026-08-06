//! 记忆注入器——冷/温记忆格式化器（纯函数，无 DB、无 async）
//!
//! ADR-002 决策 1：MemoryInjector 只负责把 store 查询出的记忆记录
//! （`ConversationContext::load_memories`，见 `crate::agent::store`）格式化为
//! system_prompt 段落；查询逻辑下沉 store，本组件是纯函数——输入 `&[MemoryRecord]`，
//! 输出 [`MemoryInjection`]，便于单元测试（无需 DB mock）。

use crate::shared::schema::memory::MemoryRecord;

/// 格式化后的记忆注入结果（ContextBuilder 按 Option 决定是否拼接段落）
#[derive(Debug, Clone, Default)]
pub struct MemoryInjection {
    /// 冷记忆段落（None = 无冷记忆，不拼接）
    pub cold_section: Option<String>,
    /// 温记忆段落（None = 无温记忆，不拼接）
    pub warm_section: Option<String>,
}

/// 记忆注入器——只负责把记忆记录格式化为 system_prompt 片段（无 DB、无 async）
///
/// 查询逻辑下沉 store（`ConversationContext::load_memories`）；
/// 本组件是纯函数，输入 `&[MemoryRecord]`，输出格式化段落，便于单元测试。
pub struct MemoryInjector {
    /// 温记忆最大注入条数（超出丢弃，默认 10）
    max_warm_records: usize,
}

impl MemoryInjector {
    /// 创建格式化器
    pub fn new(max_warm_records: usize) -> Self {
        Self { max_warm_records }
    }

    /// 格式化冷/温记忆记录为 prompt 段落
    ///
    /// - `cold` 记录：按传入顺序（store 已按 confidence 降序）格式化
    /// - `warm` 记录：截断到 max_warm_records 条后格式化
    /// - 空记录 → 对应字段为 None
    pub fn format(&self, cold: &[MemoryRecord], warm: &[MemoryRecord]) -> MemoryInjection {
        let cold_section = Self::format_cold_section(cold);
        let warm_len = warm.len().min(self.max_warm_records);
        let warm_section = Self::format_warm_section(&warm[..warm_len]);
        MemoryInjection {
            cold_section,
            warm_section,
        }
    }

    /// 格式化冷记忆为 "## 长期记忆（用户画像）" 段落
    fn format_cold_section(records: &[MemoryRecord]) -> Option<String> {
        if records.is_empty() {
            return None;
        }
        let mut lines = Vec::with_capacity(records.len());
        for r in records {
            lines.push(format!("- {}: {}", r.key, r.value));
        }
        Some(format!(
            "## 长期记忆（用户画像）\n\n以下是你已知的关于当前用户的长期偏好和背景信息:\n\n{}",
            lines.join("\n")
        ))
    }

    /// 格式化温记忆为 "## 近期记忆" 段落
    fn format_warm_section(records: &[MemoryRecord]) -> Option<String> {
        if records.is_empty() {
            return None;
        }
        let mut lines = Vec::with_capacity(records.len());
        for r in records {
            lines.push(format!("- {}: {}", r.key, r.value));
        }
        Some(format!(
            "## 近期记忆\n\n以下是从近期会话中提取的关键信息:\n\n{}",
            lines.join("\n")
        ))
    }
}
