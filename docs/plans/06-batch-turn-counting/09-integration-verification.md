# 步骤 9：集成验证

> 文件：无（验证闭环）
> 依赖：[步骤 1](./01-budget-batch-counting.md) 至 [步骤 8](./08-contract-sync.md)

---

## 目标

验证整个计划跑通：编译通过、单元/集成测试全绿、迁移可执行、契约同步无 WARN、运行时闭环（新输入 / ask_user 回复 / 恢复）符合 ADR-006 语义。

---

## 验证步骤

### 1. 依赖红线自检

```bash
# 共享层是否反向依赖应用层（应无输出）
grep -rn -E "use crate::(agent|gateway|worker|cli)" src/shared/

# 运行时主路径不得散落写入口（应无输出，checkpoint 调用除外）
grep -rn -E "\.save_msg\(|\.update_status\(|\.save_tool_execution\(" src/agent/loop_engine.rs

# decisions/ 索引完整性（应无输出）
ls decisions/*.md | grep -v TEMPLATE | grep -v README | while read f; do grep -q "$(basename $f)" decisions/README.md || echo "未登记索引: $f"; done
```

### 2. 编译 + 测试

```bash
cargo build 2>&1 | tail -5
cargo test -p mas -- unit::session:: unit::loop_engine:: unit::context:: unit::agent_store:: unit::stream_event:: --nocapture
cargo test -p mas -- integration::checkpoint_smoke --nocapture
```

### 3. 迁移执行与回滚

```bash
cargo run -- migration            # up：三表加列 + 索引调整
# 验证：\d chat_messages / \d agent_run_snapshots 含 batch / total_turns 列
cargo run -- migration rollback   # down：对称回滚后再 up 恢复（幂等）
```

### 4. selfcheck 全量自检

```bash
bash .agents/skills/mas-selfcheck/scripts/selfcheck.sh --fast
# 期望：契约同步无 WARN（步骤 8 已同步），编译与测试全过
```

### 5. 手工闭环（REPL 冒烟）

```bash
# 场景 A：两次用户输入
#   run "任务一" → 面板显示 batch=1 turn=... 
#   run "任务二" → 面板显示 batch=2 turn=0 起
# 场景 B：ask_user 挂起后回复
#   run "需要决策的任务" → waiting，batch=n
#   resume --action resume ... → 面板 batch=n（不变），replay 轮次从 n 的当前值起递增
# 场景 C：崩溃恢复（持久化模式）
#   中断后重跑 → 面板 batch / total_turns 与断点一致（turn 为 batch 内相对）
```

---

## 验收标准

- [ ] 全部编译警告清零（无未用字段/参数警告）
- [ ] 步骤 7 用例全绿，含「第二次输入 batch 递增、turn 归零」「resume 不触发新 batch」「旧快照归一」
- [ ] 迁移 up / down 幂等往返成功，`database-contract.md` 索引清单与 DB 实际一致
- [ ] selfcheck 无契约 WARN（或仅剩需人工确认的非确定性项）
- [ ] REPL 冒烟三场景（新输入 / ask_user 回复 / 恢复）面板坐标正确
- [ ] `git diff` 无遗留 `with_turn` 调用（已全部替换为 `with_coord`）
