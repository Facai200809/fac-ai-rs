# 规则镜像说明（mirror）

本目录是 `.agents/rules/` 的**镜像副本**，让 WorkBuddy 侧自包含可用（WorkBuddy 的技能/规则加载面与 Trae、Qoder 等不同，规则本身不会自动生效，靠技能与 `AGENTS.md` 引用）。

## 唯一事实源

- **改规则只改 `.agents/rules/`**，然后同步到本目录。
- 两侧差异**只允许是路径前缀**（`.agents/` ↔ `.workbuddy/`），正文必须逐字一致。

## 两份规则的分工

| 文件 | 触发方式 | 约束对象 |
|---|---|---|
| `coding-rule.md` | 常驻——编写或修改任何 `.rs` 文件前必读 | 依赖方向红线、import 与可见性、错误处理与日志、Entity/DB 约定、DTO、配置、注释命名、复用、提交前自检、Agent 运行时边界、决策存档、行为契约同步、AG-UI 协议合规 |
| `test-rule.md` | 按需——编写或修改测试代码时必看 | 测试归口（`src/test/`）、按功能点拆分、组织与命名、提交前自检 |

## 同步

```bash
cd <仓库根>
cp .agents/rules/coding-rule.md .agents/rules/test-rule.md .workbuddy/rules/
perl -pi -e 's|\.agents/|.workbuddy/|g' .workbuddy/rules/coding-rule.md
```

> 用 `perl -pi` 而非 `sed -i`：本机 `sed` 被工具链的 toybox shim 接管，`-i ''` 语义与 BSD/GNU 都不同，直接报错。

## 校验（都应无输出）

```bash
diff .agents/rules/test-rule.md .workbuddy/rules/test-rule.md
diff <(perl -pe 's|\.workbuddy/|.agents/|g' .workbuddy/rules/coding-rule.md) .agents/rules/coding-rule.md
```

## 与技能副本的关系

`.workbuddy/skills/` 是 `.agents/skills/` 的**适配副本**（改了命令路径前缀与工具名），不承诺逐字一致；同步义务与差异清单见 `.workbuddy/AGENTS.md`。
