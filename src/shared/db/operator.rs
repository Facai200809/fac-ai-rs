// 这里不绑 model，做通用增删改方法的封装
// 调用方自行构建 ActiveModel，这里负责执行

use sea_orm::{
    ActiveModelBehavior, ActiveModelTrait, DatabaseConnection, DatabaseTransaction, DeleteResult,
    EntityTrait, IntoActiveModel, TransactionTrait,
};

use crate::shared::db::SoftDeleteActiveModel;

/// 开启一个数据库事务（checkpoint 单事务提交用，见 `agent-contract.md` §7）
///
/// 事务内操作需配合 `ConnectionTrait`（`&DatabaseTransaction`）执行，
/// 完成后由调用方显式 `commit()` / `rollback()`。
pub async fn begin(db: &DatabaseConnection) -> anyhow::Result<DatabaseTransaction> {
    Ok(db.begin().await?)
}

/// 插入一条记录
///
/// 用法：
/// ```ignore
/// let user = user::ActiveModel { id: Set("xxx".into()), ... };
/// insert(db, user).await?;
/// ```
pub async fn insert<A>(
    db: &DatabaseConnection,
    active_model: A,
) -> anyhow::Result<<A::Entity as EntityTrait>::Model>
where
    A: ActiveModelTrait + ActiveModelBehavior + Send,
    <A::Entity as EntityTrait>::Model: IntoActiveModel<A> + Send,
{
    Ok(active_model.insert(db).await?)
}

/// 更新一条记录（按主键）
///
/// 用法：
/// ```ignore
/// let mut active: user::ActiveModel = model.into();
/// active.display_name = Set(Some("new".into()));
/// update(db, active).await?;
/// ```
pub async fn update<A>(
    db: &DatabaseConnection,
    active_model: A,
) -> anyhow::Result<<A::Entity as EntityTrait>::Model>
where
    A: ActiveModelTrait + ActiveModelBehavior + Send,
    <A::Entity as EntityTrait>::Model: IntoActiveModel<A> + Send,
{
    Ok(active_model.update(db).await?)
}

/// 插入或更新（根据主键是否存在自动判断）
///
/// 注意：save 返回的是 ActiveModel 自身，如需 Model 请用 insert 或 update
pub async fn save<A>(db: &DatabaseConnection, active_model: A) -> anyhow::Result<A>
where
    A: ActiveModelTrait + ActiveModelBehavior + Send,
    <A::Entity as EntityTrait>::Model: IntoActiveModel<A> + Send,
{
    Ok(active_model.save(db).await?)
}

/// 软删一条记录（设置 deleted_at 时间戳，不物理删除）
///
/// 复用 update 路径，`updated_at` 由 `before_save` 钩子自动刷新。
/// 调用方需先用 `reader::one` 加载 Model 再 `into()` 转为 ActiveModel。
///
/// 用法：
/// ```ignore
/// let model = reader::one(db, User::find_by_id(1)).await?.unwrap();
/// let active: user::ActiveModel = model.into();
/// soft_delete(db, active).await?;
/// ```
pub async fn soft_delete<A>(
    db: &DatabaseConnection,
    mut active_model: A,
) -> anyhow::Result<<A::Entity as EntityTrait>::Model>
where
    A: ActiveModelTrait + ActiveModelBehavior + SoftDeleteActiveModel + Send,
    <A::Entity as EntityTrait>::Model: IntoActiveModel<A> + Send,
{
    active_model.set_deleted_at(chrono::Utc::now().timestamp_millis());
    Ok(active_model.update(db).await?)
}

/// 删除一条记录（按 ActiveModel 主键，硬删除）
///
/// 用法：
/// ```ignore
/// let active: user::ActiveModel = model.into();
/// delete(db, active).await?;
/// ```
pub async fn delete<A>(db: &DatabaseConnection, active_model: A) -> anyhow::Result<DeleteResult>
where
    A: ActiveModelTrait + ActiveModelBehavior + Send,
{
    Ok(active_model.delete(db).await?)
}
