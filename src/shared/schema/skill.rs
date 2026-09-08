//! Skill 共享类型——catalog 元数据与 DB 持久化的统一结构。
//!
//! 对齐 Agent Skills 开放标准（agentskills.io）的 frontmatter 字段语义：
//! `name` / `description` 为必需元数据，其余字段为可选增强。
//! 本模块只定义数据结构（纯数据、无 IO），解析与校验在 agent 层完成。

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// skill 来源（决定供给路径与默认信任级）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    /// 随部署产物内置（种子落盘）
    Builtin,
    /// 租户/用户上传或安装（DB 元数据 + 沙箱文件）
    Tenant,
    /// 远程 Git URL / registry 拉取
    Remote,
}

impl SkillSource {
    /// 从 DB 存储字符串解析（未知值归为 Tenant）
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "builtin" => SkillSource::Builtin,
            "remote" => SkillSource::Remote,
            _ => SkillSource::Tenant,
        }
    }
}

/// 信任级（低信任来源需显式确认，加载时审计留痕）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillTrustLevel {
    /// 内置技能（平台官方维护）
    High,
    /// 租户上传技能
    Medium,
    /// 远程拉取 / workspace 内技能
    Low,
}

impl SkillTrustLevel {
    /// 从 DB 存储字符串解析（未知值归为 Medium）
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "high" => SkillTrustLevel::High,
            "low" => SkillTrustLevel::Low,
            _ => SkillTrustLevel::Medium,
        }
    }
}

/// skill 元数据（catalog 构建与激活的基础）
///
/// 由 loader（目录扫描）或 skill_store（DB 记录）组装，
/// agent 层据此构建 catalog、生成 system prompt 段落与激活入口。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SkillMeta {
    /// 技能名（1-64 字符，小写字母数字+连字符，与目录名一致）
    pub name: String,
    /// 描述（1-1024 字符，含触发关键词，catalog 披露依赖它）
    pub description: String,
    /// SKILL.md 绝对路径（激活时读取正文）
    pub location: String,
    /// 技能根目录（解析正文内相对路径引用用）
    pub base_dir: String,
    /// 来源
    pub source: SkillSource,
    /// 信任级
    pub trust: SkillTrustLevel,
    /// 是否启用（catalog 构建时过滤）
    pub enabled: bool,
    /// 版本（frontmatter metadata.version，缺省 "0.0.0"）
    pub version: String,
    /// 作者（frontmatter metadata.author，缺省 "unknown"）
    pub author: String,
    /// 个人 owner（ADR-031）：0 = 平台虚拟用户 0（系统保留，内置/扫描技能归属）——雪花 ID 类型，接受 string/number
    pub owner_user_id: crate::shared::schema::SnowflakeId,
    /// 可见性（ADR-031）：private | tenant | global
    pub visibility: crate::shared::schema::agent::Visibility,
}

/// Skill API 响应 DTO（不含 base_dir / location 等内部路径）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SkillApiDTO {
    /// 雪花 ID 类型
    pub id: crate::shared::schema::SnowflakeId,
    pub name: String,
    pub description: String,
    pub source: String,
    pub trust: String,
    pub enabled: bool,
    pub version: String,
    pub author: String,
    /// 激活期间允许使用的工具白名单（nil = 未声明，按默认策略）
    pub allowed_tools: Option<Vec<String>>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 创建 skill 请求体（POST /skill/create，前端表单直填 DB 字段）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SkillCreateRequest {
    /// 技能名（1-64 字符，小写字母数字+连字符，须与目录名一致）
    pub name: String,
    /// 描述（1-1024 字符，非空）
    pub description: String,
    /// 技能目录绝对路径（必传，须来自 POST /skill/preview 返回的 base_dir，落库不再二次解析 zip）
    pub base_dir: String,
    /// 信任级：high / medium / low（缺省 medium）
    #[serde(default)]
    pub trust_level: Option<String>,
    /// 版本（缺省 "0.0.0"）
    #[serde(default)]
    pub version: Option<String>,
    /// 作者（缺省 "unknown"）
    #[serde(default)]
    pub author: Option<String>,
    /// 可见性：private | tenant | global（缺省 tenant）
    #[serde(default)]
    pub visibility: Option<String>,
    /// 激活期间允许使用的工具白名单
    #[serde(default)]
    pub allowed_tools: Option<Vec<String>>,
}

/// 更新 skill 请求体（PUT /skill/{id}，字段缺省则不更新）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SkillUpdateRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// 技能目录绝对路径（可选，须来自 preview 返回的 base_dir；传入时以此为准，改名时清除旧目录）
    #[serde(default)]
    pub base_dir: Option<String>,
    #[serde(default)]
    pub trust_level: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub allowed_tools: Option<Vec<String>>,
}

/// skill 预览解析响应（POST /skill/preview，zip 只解析校验、将文件**直接落盘**到技能目录）
///
/// 复用上传 zip 的解析逻辑：解压 → 校验 → 定位 SKILL.md → 解析 frontmatter，将 zip 内文件
/// 直接写入 `{skills_dir}/{tenant_id}/{name}/` 并返回 `base_dir`，供前端回填输入组件并在
/// 二次编辑确认后把 `base_dir` 原样带回 POST /skill/create 落库（免二次解析）。
/// 注意：预览落盘不做回收，若用户最终不确认创建，会残留未登记的技能文件（已知缺陷）。
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SkillPreviewResponse {
    /// frontmatter 解析出的 name（已做合法性校验）
    pub name: String,
    /// frontmatter description
    pub description: String,
    /// frontmatter metadata.version（缺省 "0.0.0"）
    pub version: String,
    /// frontmatter metadata.author（缺省 "unknown"）
    pub author: String,
    /// 前端二次编辑的信任级默认值（tenant 来源，固定 "medium"）
    pub trust_level: String,
    /// 前端二次编辑的可见性默认值（固定 "tenant"）
    pub visibility: String,
    /// frontmatter allowed-tools 白名单（空格分隔还原为数组；nil = 未声明）
    pub allowed_tools: Option<Vec<String>>,
    /// zip 中有效文件数
    pub file_count: u64,
    /// 落盘后的技能根目录绝对路径（传到 POST /skill/create 的 base_dir 落库）
    pub base_dir: String,
}

/// Skill 导入受理响应（zip 异步：入队后立即返回 job_id）
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SkillImportAcceptResponse {
    pub job_id: crate::shared::schema::SnowflakeId,
    /// 固定为 "accepted"（异步受理确认）
    pub status: String,
}

/// Skill 导入任务状态查询响应
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SkillImportStatusDto {
    pub job_id: crate::shared::schema::SnowflakeId,
    /// pending / claimed / completed / failed
    pub status: String,
    /// 成功结果：skill name
    pub skill_name: Option<String>,
    /// 成功结果：文件数
    pub file_count: Option<u64>,
    /// 失败结果：错误信息（前端可直接展示）
    pub error_message: Option<String>,
}
