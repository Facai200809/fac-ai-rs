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
        tls_insecure: false,
    };
    let provider = build_provider_from_endpoint(&ep).expect("从端点构造 Provider 应成功");
    // 只验证构造成功，不发起真实请求
    drop(provider);
}

// ── TLS 跳过开关（env 源 LLM_TLS_INSECURE → ep.tls_insecure） ──────────

#[test]
fn tls开关_未设置_端点默认关闭() {
    let _g = _lock();
    remove_env("LLM_TLS_INSECURE");
    set_env("LLM_BASE_URL", "https://a");
    set_env("LLM_PROVIDER", "deepseek");
    set_env("LLM_API_KEY", "k");
    set_env("LLM_MODEL", "m");
    let ep = endpoint_from_env();
    assert!(!ep.tls_insecure, "未设置时应为关闭");
    _clear_llm_envs();
}

#[test]
fn tls开关_值为1_端点开启() {
    let _g = _lock();
    set_env("LLM_TLS_INSECURE", "1");
    set_env("LLM_BASE_URL", "https://a");
    set_env("LLM_PROVIDER", "deepseek");
    set_env("LLM_API_KEY", "k");
    set_env("LLM_MODEL", "m");
    let ep = endpoint_from_env();
    assert!(ep.tls_insecure, "值为 1 应开启");
    _clear_llm_envs();
}

#[test]
fn tls开关_值为true_大小写不敏感_端点开启() {
    let _g = _lock();
    set_env("LLM_TLS_INSECURE", "TRUE");
    set_env("LLM_BASE_URL", "https://a");
    set_env("LLM_PROVIDER", "deepseek");
    set_env("LLM_API_KEY", "k");
    set_env("LLM_MODEL", "m");
    let ep = endpoint_from_env();
    assert!(ep.tls_insecure, "值为 true（大写）应开启");
    _clear_llm_envs();
}

#[test]
fn tls开关_值为其他_端点关闭() {
    let _g = _lock();
    set_env("LLM_BASE_URL", "https://a");
    set_env("LLM_PROVIDER", "deepseek");
    set_env("LLM_API_KEY", "k");
    set_env("LLM_MODEL", "m");
    for v in ["0", "yes", "", "   "] {
        set_env("LLM_TLS_INSECURE", v);
        let ep = endpoint_from_env();
        assert!(!ep.tls_insecure, "值 {v:?} 应视为关闭");
    }
    _clear_llm_envs();
}

#[test]
fn tls开关_端点置true时构造provider成功() {
    let _g = _lock();
    let ep = ResolvedLlmEndpoint {
        base_url: "https://api.openai.com/v1".into(),
        provider: "openai".into(),
        model: "gpt-4o-mini".into(),
        api_key: "sk-test".into(),
        tls_insecure: true,
    };
    let provider = build_provider_from_endpoint(&ep).expect("开启 TLS 跳过也应能构造成端点的 Provider");
    drop(provider);
}

/// 清理端点相关环境变量，避免污染后续用例
fn _clear_llm_envs() {
    for name in [
        "LLM_BASE_URL",
        "LLM_PROVIDER",
        "LLM_API_KEY",
        "LLM_MODEL",
        "LLM_TLS_INSECURE",
    ] {
        remove_env(name);
    }
}