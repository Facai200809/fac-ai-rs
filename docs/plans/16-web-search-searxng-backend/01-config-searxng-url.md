# 步骤 1：配置新增 searxng-url

> 文件：`src/shared/config/loader.rs`、`src/shared/config/config.example.toml`
> 依赖：无

---

## 目标

在 `AgentConfig` 新增 `searxng_url: Option<String>` 配置项，指向自托管 SearXNG 实例地址；未配置时为 `None`（`web_search` 调用时降级报错）。

---

## 模块结构

```
src/shared/config/
├── loader.rs               ← AgentConfig 加字段 + serde 映射
└── config.example.toml     ← 加注释示例（不写空字符串）
```

---

## 核心定义

```rust
// loader.rs
pub struct AgentConfig {
    // ... 既有字段 ...
    /// 自托管 SearXNG 实例地址（如 "http://localhost:8080"）
    /// 未配置时为 None，web_search 调用时返回「未配置搜索后端」提示
    #[serde(rename = "searxng-url", default, skip_serializing_if = "Option::is_none")]
    pub searxng_url: Option<String>,
}
```

`config.example.toml` 在 `[agent]` 段追加（**注释形式**，避免 `Some("")` 触发非空校验）：

```toml
# 自托管 SearXNG 元搜索引擎实例地址（可选，缺省则不启用 web_search）
# searxng-url = "http://localhost:8080"
```

---

## 调用关系

```
config.toml → AppConfig::from_file → AgentConfig.searxng_url（Option<String>）
                                                          │
                                                          └→ build_registry 注入 WebSearchTool
```

---

## 设计要点

1. **用 `Option<String>` 而非 `String`**：SearXNG 是可选的运行时依赖，未配置时工具降级而非阻断 agent 启动。`Option<String>` 缺省为 `None`，序列化为 JSON 后是 `null`，`validate()` 的通用非空校验会跳过 `null`，因此无需加入 `EXEMPT_FIELDS`。
2. **example 用注释不用空字符串**：若写 `searxng-url = ""` 会被 serde 解析为 `Some("")`，`validate()` 会报「agent.searxng-url 不能为空」，破坏「未配置可运行」目标；注释形式让字段缺省为 `None`。
3. **配置面平移**：相较 ADR-020 删除的 `search-api-key`，新配置是实例 URL（无密钥），不增加密钥管理负担（呼应 ADR-021）。
