# DEPLOYMENT.md —— 部署形态策略

> **结论：当前阶段只建议单机部署。**
>
> 项目当前定位为**轻量应用**，单机形态即可满足容量与隔离要求，**暂不考虑分机部署与多实例部署**。
> 本文档保留分机形态的完整推演结果（拓扑、铁律、成本、触发条件），供将来条件变化时直接取用，不必重新论证。

关联：ADR-057（租户 key 鉴权通道与开放进程形态，含部署形态决策）、[`docs/research/外部系统开放接口-租户key鉴权与外部身份方案讨论稿.md`](./docs/research/外部系统开放接口-租户key鉴权与外部身份方案讨论稿.md) §6。

---

## 1. 形态总览

| 形态 | 当前 | 一句话说明 |
|---|---|---|
| **单机单实例** | ✅ **采用** | `scripts/deploy.sh` 的默认形态：一台机器上跑 gateway + worker 两个进程 |
| 多实例（同角色多进程 / 多机同角色） | ⛔ 暂不做 | 关键机制已是「多实例安全」设计，但配套（独立 node_id、配置分发、编排）未做，见 §3.3 |
| 分机（不同角色分到不同主机） | ⛔ 暂不做 | 已完成推演：收益被成本抵消，见 §4 |

---

## 2. 单机部署形态（现状）

### 2.1 进程与托管

`scripts/deploy.sh` 管理 **gateway / worker 两个独立进程**（`nohup` 托管 + PID 文件）：

- PID → `deploy/run/*.pid`，日志 → `deploy/logs/*.log`
- 配置 → `deploy/config.toml`（**一份**，两进程共用）
- 沙箱依赖（Deno / uv / Python venv + 预装白名单库）由脚本幂等安装
- 为什么不使用 `fac serve`：该子命令单进程串行启动，先跑 gateway（阻塞）会导致 worker 起不来，已废弃

```bash
bash scripts/deploy.sh deploy    # 全流程：装环境 → 编译 → 停旧 → 启新
bash scripts/deploy.sh status    # 查看 gateway / worker 状态
bash scripts/deploy.sh restart   # 停旧 + 启新
```

### 2.2 依赖组件

| 组件 | 形态 | 备注 |
|---|---|---|
| PostgreSQL | 单库单实例 | 会话、用户、租户、任务队列（`agent_run_jobs` / `skill_import_jobs`） |
| Redis | 单实例单 db | 实时事件流、run 元数据、取消标志 |
| workspace | 本地目录 `agent.workspace`（默认 `./workspace`） | gateway 的 `/upload` 写、`/media` 读，worker 的产物落盘，**共享同一目录** |

### 2.3 一次请求的链路

```
前端 ──HTTP──▶ gateway（JWT 鉴权）
                 │ 写 agent_run_jobs（status=pending）
                 ▼
              worker（PG 队列轮询 claim）
                 │ 执行 Agent Loop
                 ▼
              Redis Stream  agent:stream:{conversation_id}
                 │
              gateway SSE 桥（订阅同一 Redis）──▶ 前端
```

这条链路隐含两个**同机同实例**的硬前提：worker 与它的 SSE 消费端必须连**同一个 Redis 实例**；gateway 与 worker 必须能访问**同一个 workspace 目录**。分机要打破的正是这两条，代价见 §4.4。

---

## 3. 当前不做分机与多实例的原因

### 3.1 定位

项目当前为轻量应用，单机容量与隔离性均够用。引入分机或多实例会带来**数量级更高的运维复杂度**（多进程编排、多份配置、多套日志与监控、发布顺序对齐），而换来的容量与隔离在当前量级下并无实际收益。

### 3.2 分机

详见 §4。核心结论：**分机的收益只有「管理面在公网不可达」，而这靠「独立端口 + 绑内网网卡」在同机上即可达成；成本却是私钥外扩 + NFS + 双份运维。**

### 3.3 多实例：机制已具备，配套未做

这一点需要说清——**不是架构不支持，而是配套没做**：

**已经是「多实例安全」的设计：**

| 机制 | 位置 | 说明 |
|---|---|---|
| PG 队列原子 claim | `src/worker/job.rs::claim_pending_job` | `FOR UPDATE SKIP LOCKED`，多 worker 实例不抢同一行 |
| SSE 广播语义 | `src/gateway/service/sse.rs` | 实时用**独立非阻塞 XREAD**（不带 consumer group），每个连接各收全量；严禁 `XREADGROUP` |
| 事件通道共享 | `src/shared/redis/turn_stream.rs` | 事件写 Redis Stream，任何实例可读 |

**尚未做的配套：**

1. **每实例独立雪花 `node_id`** —— 当前 `src/cli/mod.rs::init_snowflake_per_role` 按子命令角色分配（worker 相对配置值 `+8`），**同一角色的多个实例会拿到相同 node_id**，各自 `idx` 撞值即产出相同 ID，落库触发 `chat_messages_pkey` 主键冲突（ADR-050 的真实事故）。多实例必须支持「每实例一份 node_id」。
2. **配置分发** —— 当前是一份 `deploy/config.toml` 供两进程共用；多实例需按实例分发 config。
3. **workspace 共享** —— 多实例同机可直接共享；跨机则同 §4.4 的共享存储问题。
4. **进程编排与观测** —— PID 文件 + nohup 的模型不适用于多实例，需要进程编排工具与聚合日志。

---

## 4. 分机部署策略（备查）

> 本节是完整推演结果，**当前不采用**。条件变化时（见 §4.5）可直接照此实施。

### 4.1 正确的配对形态

| 服务器 | 进程 | Redis | PG 队列 |
|---|---|---|---|
| A（内网） | `worker` + `gateway` | Redis A | 队列 A（`channel=internal`） |
| B（公网） | `worker` + `open-gateway` | Redis B | 队列 B（`channel=open`） |

两台服务器共享同一个 PostgreSQL 库（会话隔离靠既有的 `user_id` scope，已成立）。

### 4.2 三条铁律

1. **Redis 必须与自己的 worker / gateway 同实例。** 实时通道的键全为 `conversation_id` 维度：`agent:stream:{cid}`、`agent:runmeta:{cid}`、`agent:cancel:{cid}`。gateway 的 SSE 桥只从**自己连的那个 Redis 池**订阅（`src/gateway/service/sse.rs`），worker 也把事件写入**自己连的那个 Redis**。两者不同实例 → 事件写了但读不到。
2. **PG 队列必须按栈分流。** `claim_pending_job` 的 SQL **没有任何队列归属过滤**，任何 worker 都会领任何 pending job；表内也没有能表达「栈」的列。需新增 `channel` 列并让 claim 带过滤。
3. **两者必须成对拆分。** 见 §4.3。

### 4.3 组合矩阵（关键）

| Redis | PG 队列 | 结果 |
|---|---|---|
| 共用 | 共用 | ✅ 可用（即单机现状）。但 job 由哪台机执行不确定 |
| 共用 | 分开 | ✅ 可用，且 job 归属确定 |
| **分开** | **共用** | ❌ **禁止**：job 被对侧 worker 领走 → 事件写入**对侧 Redis** → 本侧 SSE 只订**本侧 Redis** → **连接长挂、turn 永不收尾**（静默失败，非报错） |
| **分开** | **分开** | ✅ 分机的正确形态 |

「分 Redis + 共队列」是唯一不可接受的组合，且其失败模式是**静默挂死**，排查成本远高于它省下的改造量。

### 4.4 四项连带成本

| # | 项 | 说明 |
|---|---|---|
| 1 | **`skill_import_jobs` 必须一起分** | worker 主循环是「先领 run job、再领 skill 导入 job」（`src/worker/mod.rs`）。open 栈不含 `/skill`，其 worker 不应领技能导入任务 |
| 2 | **雪花 `node_id` 必须为 open-worker 单独偏移** | 冲突根源是**共用 DB 的 ID 空间**，与是否共用机器无关（同 §3.3-1） |
| 3 | **A / B 必须把 workspace 挂到同一路径** | `/media` 用 `tokio::fs::read` 直读**本地盘**、无对象存储抽象（`src/gateway/handler/business/media.rs`）。不共享 → `/media` 全 404；共享（NFS）→ 物理边界被穿，隔离强度回落到与单机相同 |
| 4 | **LLM RSA 私钥必须复制到公网机** | ADR-033：`agent` / `worker`（读侧）持 `llm.private-key-pem` 解密端点 api-key（`src/shared/config/loader.rs`）。**Agent Loop 由 worker 执行，故 open-worker 必须持私钥**——分机把能解密全租户 api-key 的私钥复制到了公网机，份数 1 → 2 |

第 4 项是决定性的：它意味着「独立进程能收敛密钥面」这一收益**只对 `open-gateway`（HTTP 入口）成立，对 `open-worker` 不成立**。而只要 `/media` `/upload` 在开放子集内，open-worker 就必须与 open-gateway 同机（共享 workspace），分机无法「只搬 gateway 不搬 worker」。**分机的核心收益因此被自身成本抵消。**

### 4.5 触发重新评估的条件

出现下列任一情况时，本节结论需要重新评估：

- 合规或安全审计**强制**要求公网服务与内网服务物理分离；
- 外部调用量与数据敏感度显著上升，威胁模型从「防误用/扫描」升级为「防穿透」，此时凭据降权（受限 DB 角色）也会一并成为必做项；
- 单机容量（CPU / 内存 / IO）成为瓶颈，需要横向扩展。

---

## 5. 将来转多实例 / 分机的检查清单

- [ ] 每实例独立 `snowflake-machine-id` / `snowflake-node-id`，且角色间互不碰撞（ADR-050 教训）
- [ ] 按实例分发 `config.toml`，明确各实例的密钥持有范围
- [ ] `agent.workspace` 的共享方案（同机共享目录 / 共享存储 / 对象存储抽象）
- [ ] PG 队列 `channel` 列落地，claim SQL 带过滤（若需按栈分流）
- [ ] Redis 与事件消费端的实例配对关系确认（§4.2 铁律 1）
- [ ] 进程编排、聚合日志、健康检查与发布顺序对齐
- [ ] `spec/api-contract.md` / `spec/auth-contract.md` 明确多入口下的契约边界
- [ ] 按 `/facai-decision` 建档（部署形态属决策级变更，须先建档再实施）

---

## 6. 相关文件

| 文件 | 内容 |
|---|---|
| [`README.md`](./README.md) | 快速开始与生产部署命令 |
| [`scripts/deploy.sh`](./scripts/deploy.sh) | 单机部署脚本（gateway + worker 进程托管） |
| [`ARCHITECTURE.md`](./ARCHITECTURE.md) | 架构边界与依赖红线 |
| [`decisions/057-tenant-key-open-channel.md`](./decisions/057-tenant-key-open-channel.md) | 开放通道与开放进程形态决策 |
| [`docs/research/外部系统开放接口-租户key鉴权与外部身份方案讨论稿.md`](./docs/research/外部系统开放接口-租户key鉴权与外部身份方案讨论稿.md) | 方案讨论稿（§6 部署形态专题） |
