# ADR-050：Worker 进程雪花 ID node_id 隔离

> **状态**：Accepted
> **日期**：2026-09-12
> **取代**：无
> **被取代**：无
> **关联决策**：ADR-015（雪花 ID string 序列化）、ADR-048（用户消息收到即落盘）

---

## 背景与问题

- 生产环境出现**偶发 500 + 任务卡死（无 SSE / 无 finished / 无 failed）**。日志定位到重复异常：

  ```
  duplicate key value violates unique constraint "chat_messages_pkey"
  ```

  其中 Gateway 侧 3 次（`POST /chat` 插入用户消息时整事务回滚 → 返回 500）、Worker 侧 1 次（`run_core` 落盘时）。DB 中 `GROUP BY id` 查不到重复主键——因为冲突触发时事务**即时回滚、那条消息未落库**，故呈**偶发瞬时碰撞**。

- 根因：Gateway 与 Worker 是两个**独立操作系统进程**（`fac_ai gateway` / `fac_ai worker`），各自持有一个进程级 `ID_GEN`（`OnceLock<Mutex<SnowflakeIdGenerator>>`）。`rs-snowflake` 的位布局为：

  ```
  id = last_time_millis << 22 | machine << 17 | node << 12 | idx
  ```

  - `rs-snowflake::generate()` 采用 **批量复用时间戳**：`idx`（0~4095）递增期间复用同一个 `last_time_millis`，每 4096 个 ID 后刷新一次。
  - 生产配置将 `snowflake-machine-id=1 / snowflake-node-id=1` 同时给 Gateway 与 Worker 两个进程使用，且两进程近乎同时启动（`last_time_millis` 相同、`idx` 各从 0 独立递增）。当两者 `idx` 恰好命中同值 → 产出的 ID **逐位相同** → 落库 `chat_messages_pkey` 冲突。这不是代码缺陷，而是**同一套 ID 生成代码被复制到两个无隔离配置的进程**，ID 空间重叠。

- 澄清：**并非 Gateway / Worker 各自拥有"独立的一套生成逻辑"**，而是共享 [shared/models/base.rs](../src/shared/models/base.rs) 的同一实现；只是 `ID_GEN` 是进程内 `static`，不跨进程共享，导致两进程各自一份独立状态。

## 决策

**雪花 ID 生成器初始化从 `main.rs` 下移到 `cli::run`，按子命令角色分配 ID 位组：Worker 使用配置 `node_id` 基础上+8（`rem_euclid(32)`，落在 0~31 合法区间）的偏移值，Gateway 及其余命令保持配置值。**

细化为：

1. **初始化入口迁移**：删除 [main.rs](../src/main.rs) 中对 `base::init_snowflake` 的调用，改由 `cli::run` 在解析子命令后、`match` 分发前调用 `init_snowflake_per_role`。原因：`init_snowflake` 底层是 `OnceLock::set`（第二次调用静默失败），若 main 先初始化，Worker 分支的偏移会被吞掉，故必须挪到能按角色区分的唯一入口。
2. **角色区分**：`Commands::Worker` → `node_id = (cfg.snowflake_node_id + WORKER_NODE_OFFSET).rem_euclid(32)`；其余命令（含 Gateway）→ 配置原值。机器位 `machine_id` 保持配置值不变（本机单部署，machine 用于区分物理机）。
3. **偏移量** `WORKER_NODE_OFFSET = 8`：保证 Worker 与 Gateway 的 `node<<12` 位组不同，即使 `last_time_millis` 与 `idx` 撞同值，整体 ID 也永不相等，跨进程碰撞从根上消除。
4. 不改变 `base::next_id()`、Entity `before_save`、DB 主键语义——只调整不同进程的 ID 分配源。

### 备选方案对比

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| A.（采纳）代码内 node_id 偏移 | 改动最小、无需动配置结构、不破坏历史数据（gateway 保持原值） | node 偏移为代码内常量，需注释说明 | **采纳** |
| B. 配置新增 worker-node 字段 | 可独立配置 | 需改 loader/SystemConfig schema 与迁移，改动面大 | 放弃 |
| C. 部署给两进程不同的 config.toml | 纯运维、不动代码 | 两份配置漂移风险、与"单一 FACAI_CONFIG"工程约定冲突 | 放弃 |

## 理由

1. **消除跨进程 ID 碰撞**：不同进程的 `node` 位组不同即 `id` 不可能相等，从根上根治 `chat_messages_pkey` 主键冲突导致的偶发 500。
2. **改动最小且不破坏历史数据**：Gateway 及存量数据继续用配置的 `node_id=1`，未来 Worker 用 `node_id=9`，与历史已落库 ID 永不重叠（历史无该 ID 位组）。
3. **单一入口、幂等安全**：初始化唯一化到 `cli::run`，规避 `OnceLock::set` 二次调用被吞的隐蔽缺陷；worker 角色区分集中在一处，可读性佳。
4. **符合架构分层**：`machine_id` 保持物理机语义（本机=1），`node_id` 承担同机不同运行进程的区分职责，符合雪花算法"每节点唯一"的标准部署要求。

## 正面后果

- 根治"偶发 500 + 任务卡死"中由主键冲突引起的一类（Gateway `POST /chat` 事务回滚）。
- 无需改动数据库、无需迁移、无需部署双配置；只升级二进制并重启 gateway/worker 即生效。
- `node_id` 语义与雪花算法标准对齐，未来多 worker/多实例扩展时天然可扩展。

## 负面后果与缓解

- **node 偏移为代码内魔法常量**。
  - 缓解：`WORKER_NODE_OFFSET` 定义常量化并文档注释（引用本 ADR），避免散落。
- **`node_id` 有效范围 0~31**，配置值接近界限时偏移 +8 可能溢出。
  - 缓解：用 `rem_euclid(32)` 折返到合法区间，保证 `node_id ∈ [0,31]`；且偏移 8 与 32 不成倍，折返后 Worker 的 `node_id` 必不同于 Gateway（`≡8≠0 mod 32`）。
- **仅缓解主键冲突一类问题**：前端"卡死"还叠加 LLM 上游 502 与前端兜底缺失（ADR-048 已即时落盘、ADR 之外的前端侧问题，本期不scope）。
  - 缓解：此 ADR 聚焦后端 ID 碰撞根治；其余归独立跟踪。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-09-12 | 初次建档：Worker 进程 node_id 偏移，根治跨进程雪花 ID 碰撞导致的 `chat_messages_pkey` 主键冲突 |