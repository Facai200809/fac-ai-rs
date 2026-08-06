//! Admin 子命令：管理后台用户（超级管理员等）。
//!
//! 使用方式：
//! ```bash
//! cargo run -- admin add-admin
//! ```
//!
//! 执行流程：交互式收集用户信息 → argon2 哈希密码 → 写入 `sys_users` 表。
//! 超级管理员固定挂到 tenant_id = 1 的默认租户，status = "active"。

// selfcheck:ignore-coverage
// 交互式 CLI + 活体数据库写入，无可测纯逻辑（stdin / DB 依赖）

use std::io::{self, Write};

use clap::Subcommand;
use sea_orm::Set;

use crate::shared::auth;
use crate::shared::config::loader::AppConfig;
use crate::shared::db::connector;
use crate::shared::db::operator;
use crate::shared::models::system::user;

/// Admin 子命令
#[derive(Subcommand)]
pub enum AdminCommand {
    /// 交互式创建超级管理员账户
    AddAdmin,
}

/// Admin 子命令入口
pub fn run(cmd: AdminCommand, cfg: &AppConfig) -> anyhow::Result<()> {
    match cmd {
        AdminCommand::AddAdmin => add_admin(cfg),
    }
}

/// 交互式创建超级管理员。
///
/// 依次提示输入：用户名、密码（二次确认）、显示名称、邮箱、手机号，
/// 然后 argon2 哈希密码并写入数据库。
fn add_admin(cfg: &AppConfig) -> anyhow::Result<()> {
    println!("═══ 创建超级管理员 ═══\n");

    let username = prompt_non_empty("用户名");
    let password = prompt_password_confirm();
    let display_name = prompt_optional("显示名称");
    let email = prompt_optional("邮箱");
    let phone = prompt_optional("手机号");

    // argon2 哈希密码
    let password_hash = auth::hash_password(&password)?;

    println!("\n正在连接数据库 {}:{}...", cfg.database.host, cfg.database.port);

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let db = connector::connect(&cfg.database).await?;

        // 构造 ActiveModel：超级管理员挂默认租户、status = active
        let active = user::ActiveModel {
            tenant_id: Set(1),
            username: Set(username),
            password_hash: Set(password_hash),
            role: Set("super_admin".into()),
            email: Set(email),
            phone: Set(phone),
            display_name: Set(display_name),
            group_id: Set(None),
            status: Set("active".into()),
            ..Default::default()
        };

        let model = operator::insert(&db, active).await?;

        println!("\n✓ 超级管理员创建成功！");
        println!("  ID:          {}", model.id);
        println!("  用户名:      {}", model.username);
        println!("  租户 ID:     {}", model.tenant_id);
        if let Some(ref email) = model.email {
            println!("  邮箱:        {email}");
        }
        if let Some(ref phone) = model.phone {
            println!("  手机号:      {phone}");
        }

        Ok(())
    })
}

// ── 交互式输入工具 ──

/// 读取一行输入（trim 后返回，空行返回空字符串）。
fn read_line() -> String {
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .expect("读取输入失败");
    input.trim().to_string()
}

/// 提示输入非空字段，循环直到输入合法。
fn prompt_non_empty(label: &str) -> String {
    loop {
        print!("{label}: ");
        io::stdout().flush().unwrap();
        let input = read_line();
        if input.is_empty() {
            println!("  ✗ {label} 不能为空，请重新输入");
            continue;
        }
        return input;
    }
}

/// 提示输入可选字段，空行直接回车跳过返回 None。
fn prompt_optional(label: &str) -> Option<String> {
    print!("{label}（可留空）: ");
    io::stdout().flush().unwrap();
    let input = read_line();
    if input.is_empty() {
        None
    } else {
        Some(input)
    }
}

/// 提示输入密码并二次确认，两次一致且非空才通过。
fn prompt_password_confirm() -> String {
    loop {
        print!("密码: ");
        io::stdout().flush().unwrap();
        let pwd1 = read_password();
        if pwd1.is_empty() {
            println!("  ✗ 密码不能为空，请重新输入");
            continue;
        }
        if pwd1.len() < 6 {
            println!("  ✗ 密码至少 6 位，请重新输入");
            continue;
        }

        print!("确认密码: ");
        io::stdout().flush().unwrap();
        let pwd2 = read_password();

        if pwd1 != pwd2 {
            println!("  ✗ 两次输入不一致，请重新输入");
            continue;
        }
        return pwd1;
    }
}

/// 读取密码输入（禁用终端回显）。
fn read_password() -> String {
    rpassword::read_password().unwrap_or_default()
}
