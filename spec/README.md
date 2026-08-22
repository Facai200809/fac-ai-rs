# MAS 行为契约（Behavioral Specification）

> 本目录定义 MAS 系统在各个领域的**可观测行为保证**——即消费者（开发者、测试、外部调用方）可以依赖的契约。
>
> 与 `ARCHITECTURE.md`（架构边界）和 `coding-rule.md`（编码规范）互补：
> - ARCHITECTURE.md 约束「代码怎么组织」
> - coding-rule.md 约束「代码怎么写」
> - **本 spec 约束「系统怎么表现」**

---

## 契约索引

| 文件 | 领域 | 核心问题 |
|------|------|----------|
| [agent-contract.md](./agent-contract.md) | Agent 运行时 | master loop 循环、Tool 系统、Hook 引擎、Session/预算、Provider 适配、持久化策略、脚本沙箱、Agent 定义模型（ADR-031） |
| [database-contract.md](./database-contract.md) | 数据库 | 表结构、ID/时间戳约定、软删行为、多租户隔离 |
| [api-contract.md](./api-contract.md) | HTTP API | 端点定义、请求/响应格式、错误码、分页/过滤、Doc MCP 文档服务（ADR-029） |
| [auth-contract.md](./auth-contract.md) | 认证与安全 | JWT 生命周期、白名单放行、多租户强制隔离 |
| [migration-contract.md](./migration-contract.md) | 数据迁移 | 版本化迁移、幂等保证、新增迁移流程 |

---

## 契约优先级

当契约与代码实现冲突时：
1. **契约正确** → 修复代码实现以符合契约
2. **契约过时** → 先更新契约文档，再调整代码

契约的变更需经全体协作方确认，变更原因记录在 commit message 中。

---

## 术语约定

| 术语 | 含义 |
|------|------|
| **保证（MUST）** | 系统的强制行为，违反即为 Bug |
| **应当（SHOULD）** | 推荐行为，有合理理由时可偏离 |
| **绝不允许（MUST NOT）** | 明确禁止的行为 |
