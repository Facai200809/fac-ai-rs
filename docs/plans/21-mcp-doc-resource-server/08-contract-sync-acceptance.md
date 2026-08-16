# 步骤 8：契约同步、测试与验收闭环

> 文件：`spec/api-contract.md`（新增 doc MCP 服务契约小节）、`src/test/unit/mcp_doc/*`（补齐登记）、`ARCHITECTURE.md`（如步骤 1 有遗漏补全）
> 依赖：[步骤 6](./06-http-server-assembly.md)、[步骤 7](./07-auth-metadata.md)

---

## 目标

收尾闭环：将 doc MCP 服务的可观测行为写入行为契约（spec/api-contract.md），跑通全量单测 + 冒烟测试，最后按「gen-doc → 重启」工作流手工验收 4 个工具，确认「一次编写、后续无需改动」成立。

---

## 模块结构

```
spec/
└── api-contract.md              ← 新增「Doc MCP 服务」契约小节（工具契约 / 数据源 / 安全基线）
src/test/unit/mcp_doc/
├── mod.rs                       ← 登记 spec_parse / endpoint_query / schema_expand
├── spec_parse.rs                ← 步骤 2 已建
├── endpoint_query.rs            ← 步骤 3 已建
└── schema_expand.rs             ← 步骤 4 已建
src/test/integration/
└── mcp_doc_smoke.rs             ← 步骤 6 已建（#[ignore]，CI 按需启用）
```

---

## 核心定义

### spec/api-contract.md：新增「Doc MCP 服务」契约小节

```markdown
## Doc MCP 服务（ADR-029）

> 独立应用层服务，`cargo run doc-mcp-server` 启动；以 openapi.yaml 为唯一真相源，
> 仅 Streamable HTTP 传输（端点 URL = `http://{host}:{port}/mcp`）。

- **数据源**：`[doc-mcp].openapi-path` 指向的 openapi.yaml（由 `fac gen-doc` 生成）。
  - 启动时加载解析，失败 **MUST** 报错退出并提示先执行 `fac gen-doc`（不静默降级）。
  - 接口变更流程 = 重新 gen-doc → 重启服务，MCP 代码零改动（不做热更）。
- **工具契约**：
  - `list_endpoints`：入参 tag / path / method / keyword / limit（全可选，默认 50 上限 200）；
    返回 { total, items: [{method, path, tag, operation_id?, summary?, auth?}] }。
  - `get_endpoint`：入参 method（必填）+ path（必填，`(method, path)` 唯一标识）；
    返回完整契约：parameters / request_body / responses（schema 已递归展开）+ auth。
  - `get_schema`：入参 name（必填）+ depth（默认 5 上限 10）；
    返回自包含 JSON 树；循环引用 / 超深 / 缺失 ref 处保留 `$ref` 并带 note 标注。
  - `get_server_info`：无参；返回 spec 标题 / 版本 / 更新时间 / 端点与 schema 计数 / tag 清单。
- **安全基线**：默认 `127.0.0.1` 监听；仅暴露接口契约（不含业务数据与密钥）；
  服务自身强鉴权为可配置后置项（本阶段不提供）。
- **鉴权要求**：`get_endpoint.auth` 来源为 spec 的 `x-auth` 扩展（gateway gen-doc 按中间件
  白名单常量标注；public / jwt / admin / super_admin）。【如用户选择方案 B，此处改为
  「MCP 内置静态映射表（与中间件白名单平行维护）」】
```

> 同步登记：`api-contract.md` 的契约索引 / 相关小节交叉引用；如 selfcheck 对「新增服务」有
> 确定性缺失项（如工具清单未登记），按 §12.3 自动修补逻辑幂等追加。

### 测试清单（src/test/unit/mcp_doc/）

| 文件 | 覆盖点 |
|------|--------|
| `spec_parse.rs`（步骤 2） | 真实 gen-doc 片段解析；`{}` 空对象 schema；`type: [integer, 'null']`；`$ref` 兄弟字段；未知字段忽略；文件缺失报错提示 |
| `endpoint_query.rs`（步骤 3） | tag/path/method/keyword 过滤（AND）；大小写不敏感；limit 截断 + total；`(method, path)` 定位；无 operationId 端点 |
| `schema_expand.rs`（步骤 4） | 嵌套 $ref 展开；循环引用标注；深度截断；缺失 ref 标注；Raw 透传 |

`src/test/unit/mcp_doc/mod.rs` 登记三个子模块（test-rule §2）。

### 验收流程（手工）

```bash
# 1. 生成最新契约
cargo run -- gen-doc                        # 产出 ./openapi.yaml

# 2. 启动服务（默认 127.0.0.1:8081）
cargo run -- doc-mcp-server

# 3. 用任意 MCP 客户端接入验证 4 工具（二选一）：
#    3a. 平台自举：另一终端执行
#        cargo run -- mcp add http://127.0.0.1:8081/mcp --name doc --yes
#        cargo run -- mcp inspect doc        # 应列出 4 个工具
#        （agent 会话中调用 list_endpoints / get_endpoint / get_schema / get_server_info）
#    3b. 通用客户端（Claude Desktop / Cursor / curl POST /mcp 手测 initialize + tools/call）
#        预期：list_endpoints 返回 gateway 全量端点；get_endpoint 返回展开后契约；
#              get_schema 返回自包含字段树；get_server_info 返回统计与 spec 时间戳

# 4. 「一次编写」验证：修改任意 handler 的 description（或新增端点）→ 重新 gen-doc
#    → 重启 doc-mcp-server → get_endpoint / list_endpoints 立即反映新契约，MCP 代码零改动

# 5. 全量自检
cargo test --lib
bash .agents/skills/facai-selfcheck/scripts/selfcheck.sh --fast
```

---

## 调用关系

```
验收链路（手工 + 自动）：
  fac gen-doc ──→ openapi.yaml ──→ doc-mcp-server（内存索引）
                                      └─ MCP 客户端（fac mcp / 通用客户端）
  cargo test --lib ──→ unit/mcp_doc/*（纯函数单测）
  selfcheck --fast ──→ 依赖红线 + 契约同步 + 编译
```

---

## 设计要点

1. **契约先行收尾**：行为契约（spec/）约束「系统怎么表现」，新增的服务 / 工具 / 配置必须落在契约里（coding-rule §12 检查义务）。契约内容与 ADR-029 决策逐条对齐（数据源 / 传输 / 工具集 / 安全基线），实现与契约在验收步骤互相印证。

2. **「一次编写」用可执行步骤验证而非口头承诺**：验收第 4 步构造「改描述 / 加端点 → gen-doc → 重启 → 查询反映」的完整回路，从流程上证明 MCP 代码零改动即可跟随契约演进——这正是用户需求的核心验收点。

3. **测试颗粒度按功能点拆分**：解析 / 检索 / 展开三个功能点三个文件（test-rule §2），fixture（最小 SpecDoc 构造工厂）在同功能点文件内私有，跨文件复用时才上提共享文件。

4. **冒烟测试不阻塞常规测试**：`src/test/integration/mcp_doc_smoke.rs` 以 `#[ignore]` 标注（需网络栈），`cargo test --lib` 默认只跑纯逻辑单测，CI 按需启用冒烟。

5. **契约差异留痕**：若用户最终选择方案 B（鉴权静态表），本步契约小节同步改为 B 的语义，并在契约中显式登记「鉴权规则需双处维护」的已知限制——契约诚实记录行为与维护债，避免未来误以为「MCP 侧规则自动同步」。
