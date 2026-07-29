// 这里不绑 model，做通用增删改方法的封装
// 调用方自行构建 ActiveModel，这里负责执行

use sea_orm::{
    ActiveModelBehavior, ActiveModelTrait, DatabaseConnection, DeleteResult, EntityTrait,
    IntoActiveModel,
};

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
