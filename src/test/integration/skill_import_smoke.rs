//! Skill 导入异步队列集成测试（需 DB 连接，#[ignore] 默认跳过）。
//!
//! 验证 worker/skill_import 的完整链路：zip 解压 → 校验 → 落库 agent_skills → job 标记完成/失败。

// selfcheck:ignore-coverage — 集成测试需活体 PG，#[ignore] 默认跳过

use std::io::Write;
use std::path::PathBuf;

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set};

use crate::shared::config::loader::AppConfig;
use crate::shared::db::{connector, operator};
use crate::shared::models::agent::{agent_skill, skill_import_job};
use crate::shared::models::base;
use crate::worker::skill_import;

/// 辅助：连接测试 DB（从 config.toml 读取）
async fn test_db() -> DatabaseConnection {
    // 与本套件共用模式：先初始化雪花生成器，否则 next_id() 返回 0，
    // operator::insert 自动填充的所有主键 id 均为 0 → 主键冲突。
    // init 仅在进程级 OnceLock 首次生效，跨测试重复调用安全。
    base::init_snowflake(1, 1);
    let cfg = AppConfig::from_file("src/shared/config/config.toml").expect("加载配置失败");
    connector::connect(&cfg.database).await.expect("连接 DB 失败")
}

/// 辅助：在内存构造 zip（files 为 (相对路径, 内容)），返回字节
fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let options = zip::write::SimpleFileOptions::default();
        for (name, data) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }
    buf.into_inner()
}

/// 辅助：写入一个 pending skill_import_job，返回 (Model, zip 绝对路径)
async fn insert_import_job(
    db: &DatabaseConnection,
    staging: &PathBuf,
    filename: &str,
    zip_bytes: &[u8],
    description: Option<String>,
) -> skill_import_job::Model {
    std::fs::create_dir_all(staging).unwrap();
    let zip_path = staging.join(format!("{}.zip", base::next_id()));
    std::fs::write(&zip_path, zip_bytes).unwrap();

    let active = skill_import_job::ActiveModel {
        tenant_id: Set(1),
        user_id: Set(1),
        status: Set("pending".into()),
        filename: Set(filename.into()),
        staging_zip_path: Set(zip_path.to_string_lossy().into_owned()),
        description: Set(description),
        ..Default::default()
    };
    operator::insert(db, active).await.expect("插入导入 job 失败")
}

/// 生成唯一合法 skill name，避免重复运行残留
fn unique_skill_name(prefix: &str) -> String {
    format!("{prefix}-{}", base::next_id())
}

/// 清理：删除 agent_skill 行 + 技能目录
async fn cleanup_skill(db: &DatabaseConnection, skills_dir: &str, name: &str) {
    let _ = agent_skill::Entity::delete_many()
        .filter(agent_skill::Column::Name.eq(name))
        .exec(db)
        .await;
    let dir = PathBuf::from(skills_dir).join(name);
    if dir.exists() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[tokio::test]
#[ignore]
async fn skill_import_success() {
    let db = test_db().await;
    let cfg = AppConfig::from_file("src/shared/config/config.toml").unwrap();
    let staging = PathBuf::from(&cfg.agent.skill_import_staging);
    let name = unique_skill_name("it-skill");
    let skill_md = format!("---\nname: {name}\ndescription: 集成测试技能\n---\n# Body");

    let job = insert_import_job(&db, &staging, "demo.zip", &make_zip(&[
        ("SKILL.md", skill_md.as_bytes()),
        ("scripts/tool.ts", b"// tool"),
    ]), None).await;
    let job_id = job.id;

    skill_import::execute_skill_import(&cfg, &db, job).await;

    let row = skill_import_job::Entity::find_by_id(job_id).one(&db).await.unwrap().unwrap();
    assert_eq!(row.status, "completed", "成功导入应标记 completed");
    assert_eq!(row.skill_name, Some(name.clone()));
    assert_eq!(row.file_count, Some(2));

    let sk = agent_skill::Entity::find()
        .filter(agent_skill::Column::Name.eq(&name))
        .one(&db)
        .await
        .unwrap();
    assert!(sk.is_some(), "agent_skills 应落库");

    let dir = PathBuf::from(&cfg.agent.skills_dir).join(&name);
    assert!(dir.join("SKILL.md").exists(), "技能目录应落盘");

    // 清理
    cleanup_skill(&db, &cfg.agent.skills_dir, &name).await;
    let _ = skill_import_job::Entity::delete_many()
        .filter(skill_import_job::Column::Id.eq(job_id))
        .exec(&db)
        .await;
}

#[tokio::test]
#[ignore]
async fn skill_import_wrapper_dir_stripped() {
    // 验证：zip 顶层带与技能同名包装目录（如 pptx/SKILL.md）时，发布应剥掉包装目录，
    // 使 {skills_dir}/{name}/SKILL.md 直接存在（激活/脚本定位依赖平铺布局）。
    let db = test_db().await;
    let cfg = AppConfig::from_file("src/shared/config/config.toml").unwrap();
    let staging = PathBuf::from(&cfg.agent.skill_import_staging);
    let name = unique_skill_name("wrap-skill");
    let skill_md = format!("---\nname: {name}\ndescription: 包装目录技能\n---\n# Body");

    let job = insert_import_job(
        &db,
        &staging,
        "wrapped.zip",
        &make_zip(&[
            ("pptx/SKILL.md", skill_md.as_bytes()),
            ("pptx/scripts/tool.py", b"print('tool')"),
            ("readme.md", b"# outer junk (should not be published)"),
        ]),
        None,
    )
    .await;
    let job_id = job.id;

    skill_import::execute_skill_import(&cfg, &db, job).await;

    let row = skill_import_job::Entity::find_by_id(job_id).one(&db).await.unwrap().unwrap();
    assert_eq!(row.status, "completed", "包装目录技能应导入成功");
    let dir = PathBuf::from(&cfg.agent.skills_dir).join(&name);
    assert!(
        dir.join("SKILL.md").is_file(),
        "包装目录应被剥掉，SKILL.md 应直接位于技能根：{}",
        dir.display()
    );
    assert!(
        dir.join("scripts").join("tool.py").is_file(),
        "脚本应随技能根平铺发布"
    );
    assert!(
        !dir.join("readme.md").exists(),
        "包装目录之外的顶层杂项不应被发布"
    );

    // 清理
    cleanup_skill(&db, &cfg.agent.skills_dir, &name).await;
    let _ = skill_import_job::Entity::delete_many()
        .filter(skill_import_job::Column::Id.eq(job_id))
        .exec(&db)
        .await;
}

#[tokio::test]
#[ignore]
async fn skill_import_missing_skill_md_fails() {
    let db = test_db().await;
    let cfg = AppConfig::from_file("src/shared/config/config.toml").unwrap();
    let staging = PathBuf::from(&cfg.agent.skill_import_staging);

    let job = insert_import_job(&db, &staging, "no-skill.zip", &make_zip(&[
        ("readme.md", b"# no skill here"),
    ]), None).await;
    let job_id = job.id;

    skill_import::execute_skill_import(&cfg, &db, job).await;

    let row = skill_import_job::Entity::find_by_id(job_id).one(&db).await.unwrap().unwrap();
    assert_eq!(row.status, "failed", "缺 SKILL.md 应失败");
    let err = row.error_message.unwrap_or_default();
    assert!(err.contains("缺少 SKILL.md"), "错误信息应指向缺 SKILL.md，实际: {err}");

    let _ = skill_import_job::Entity::delete_many()
        .filter(skill_import_job::Column::Id.eq(job_id))
        .exec(&db)
        .await;
}

#[tokio::test]
#[ignore]
async fn skill_import_duplicate_fails() {
    let db = test_db().await;
    let cfg = AppConfig::from_file("src/shared/config/config.toml").unwrap();
    let staging = PathBuf::from(&cfg.agent.skill_import_staging);
    let name = unique_skill_name("it-skill");

    // 第一次导入成功
    let skill_md = format!("---\nname: {name}\ndescription: 集成测试技能\n---\n# Body");
    let first = insert_import_job(&db, &staging, "first.zip", &make_zip(&[
        ("SKILL.md", skill_md.as_bytes()),
    ]), None).await;
    skill_import::execute_skill_import(&cfg, &db, first.clone()).await;
    assert_eq!(first.status, "pending");

    let first_row = skill_import_job::Entity::find_by_id(first.id).one(&db).await.unwrap().unwrap();
    assert_eq!(first_row.status, "completed");

    // 第二次同名导入失败
    let second = insert_import_job(&db, &staging, "second.zip", &make_zip(&[
        ("SKILL.md", skill_md.as_bytes()),
    ]), None).await;
    skill_import::execute_skill_import(&cfg, &db, second.clone()).await;

    let second_row = skill_import_job::Entity::find_by_id(second.id).one(&db).await.unwrap().unwrap();
    assert_eq!(second_row.status, "failed", "同名重复导入应失败");
    let err = second_row.error_message.unwrap_or_default();
    assert!(err.contains("已存在"), "错误信息应指向同名冲突，实际: {err}");

    // 清理
    cleanup_skill(&db, &cfg.agent.skills_dir, &name).await;
    for jid in [first.id, second.id] {
        let _ = skill_import_job::Entity::delete_many()
            .filter(skill_import_job::Column::Id.eq(jid))
            .exec(&db)
            .await;
    }
}