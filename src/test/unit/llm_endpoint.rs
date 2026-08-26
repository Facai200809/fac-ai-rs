//! LLM 运行时端点装配测试（plan 24 步骤 2，src/agent/provider/mod.rs 的 endpoint_from_env）。
//!
//! `endpoint_from_env` 读取进程环境变量，多测试并发会互相污染，
//! 故本文件内所有用例共用一把 `std::sync::Mutex` 串行执行。

use std::sync::{Mutex, MutexGuard};

use crate::agent::provider::{build_provider_from_endpoint, endpoint_from_env, ResolvedLlmEndpoint};

/// 串行闸门：避免并发测试互相覆盖环境变量
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn _lock() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

/// 设置环境变量（EDITION 2024 下为 unsafe，测试内统一包装）
fn set_env(name: &str, value: &str) {
    unsafe {
        std::env::set_var(name, value);
    }
}

/// 清除环境变量（EDITION 2024 下为 unsafe，测试内统一包装）
fn remove_env(name: &str) {
    unsafe {
        std::env::remove_var(name);
    }
}

#[test]
fn 环境变量齐备_装配端点成功() {
    let _g = _lock();
    set_env("LLM_BASE_URL", "https://api.deepseek.com/v1");
    set_env("LLM_PROVIDER", "deepseek");
    set_env("LLM_API_KEY", "sk-demo-key");
    set_env("LLM_MODEL", "deepseek-chat");

    let ep = endpoint_from_env();
    assert_eq!(ep.base_url, "https://api.deepseek.com/v1");
    assert_eq!(ep.provider, "deepseek");
    assert_eq!(ep.api_key, "sk-demo-key");
    assert_eq!(ep.model, "deepseek-chat");

    // 缓存清理
    remove_env("LLM_BASE_URL");
    remove_env("LLM_PROVIDER");
    remove_env("LLM_API_KEY");
    remove_env("LLM_MODEL");
}

#[test]
#[should_panic(expected = "缺少环境变量 LLM_BASE_URL")]
fn 缺少BASE_URL_直接panic() {
    let _g = _lock();
    remove_env("LLM_BASE_URL");
    set_env("LLM_PROVIDER", "deepseek");
    set_env("LLM_API_KEY", "k");
    set_env("LLM_MODEL", "m");
    let _ = endpoint_from_env();
}

#[test]
#[should_panic(expected = "缺少环境变量 LLM_MODEL")]
fn 缺少MODEL_直接panic() {
    let _g = _lock();
    set_env("LLM_BASE_URL", "https://a");
    set_env("LLM_PROVIDER", "deepseek");
    set_env("LLM_API_KEY", "k");
    remove_env("LLM_MODEL");
    let _ = endpoint_from_env();
}

#[test]
#[should_panic(expected = "缺少环境变量 LLM_API_KEY")]
fn APIKEY为空串_直接panic() {
    let _g = _lock();
    set_env("LLM_BASE_URL", "https://a");
    set_env("LLM_PROVIDER", "deepseek");
    set_env("LLM_API_KEY", "   ");
    set_env("LLM_MODEL", "m");
    let _ = endpoint_from_env();
}

#[test]
fn 可构造Provider_但不发起请求() {
    let ep = ResolvedLlmEndpoint {
        base_url: "https://api.openai.com/v1".into(),
        provider: "openai".into(),
        model: "gpt-4o-mini".into(),
        api_key: "sk-test".into(),
    };
    let provider = build_provider_from_endpoint(&ep).expect("从端点构造 Provider 应成功");
    // 只验证构造成功，不发起真实请求
    drop(provider);
}