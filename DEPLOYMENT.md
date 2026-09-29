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
| **单机双进程（内部面）** | ✅ **采用** | `scripts/deploy.sh` 的默认形态：一台机器上跑 gateway + worker 两个进程 |
| **单机三进程（内部面 + 对外开放面）** | ✅ **采用（接入外部平台时）** | 同宿主再加一个 `open-gateway`（`fac open-gateway`）：gateway + worker + open-gateway，**三者共享 DB / Redis / workspace**（ADR-057 决策 8/9/12）。详见 §2.1 |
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

**开放进程（`fac open-gateway`，ADR-057 决策 3/7/8）**——仅需接入外部平台时启动；
不接外部平台时不启，形态即上面的双进程。

- **独立配置文件** `config.open.toml`（模板 [`deploy/config.open.toml.example`](./deploy/config.open.toml.example)）：
  该文件**必须整体省略** `[gateway] jwt-secret` 键——**不是置空串**。省略即 `None`，置空串会得到
  `Some("")`，会被判为「持有了内部签名密钥」而**拒绝启动**（`validate_for(OpenGateway)` 的
  反向检查，`auth-contract.md` §10）。启动失败信息会指向「若确需内网网关，请用 `fac gateway`」。
- **独立监听**：地址取 `[open]` 段的 `host` / `port`，与 `[gateway] host/port` 无关
  （`[gateway]` 段在 open 进程里只为占位，其值不被使用）。
- **`scripts/deploy.sh` 未纳入 open 进程托管**：该脚本按进程角色管理 gateway / worker。
  现阶段的托管方式是自行 `nohup`（PID / 日志建议与既有约定对齐）：

  ```bash
  FACAI_CONFIG=deploy/config.open.toml \
    nohup target/release/fac open-gateway > deploy/logs/open-gateway.log 2>&1 &
  ```

  > **已裁定（2026-09-29）本阶段不纳入**：纳入托管须同时改造配置分发（open 需独立
  > `config.open.toml`，而该脚本现按「一份 config 供 gateway / worker 共用」建模）与部署流程，
  > 属独立改造。将来若要统一托管（纳入 `deploy` / `stop` / `status`，同步 `deploy/run/*.pid`
  > 与日志路径），单列一项再实施。
- **TLS 由反代终结**：open 进程本身不实现 TLS，由前置 Nginx / 网关负责。

### 2.2 依赖组件

| 组件 | 形态 | 备注 |
|---|---|---|
| PostgreSQL | 单库单实例 | 会话、用户、租户、任务队列（`agent_run_jobs` / `skill_import_jobs`）、租户 key 与外部身份映射。**open-gateway 与内网进程同库**（ADR-057 决策 12） |
| Redis | 单实例单 db | 实时事件流、run 元数据、取消标志。**open-gateway 与 worker 必须连同一实例**（否则 open 建会话、worker 写事件、二者的 SSE 消费端读不到同一流） |
| workspace | 本地目录 `agent.workspace`（默认 `./workspace`） | gateway 的 `/upload` 写、`/media` 读，worker 的产物落盘，**open-gateway 的 `/upload` 写与 `/media` 读**——**共享同一目录**（ADR-057 决策 9：open 与 Worker 指向不同目录则开放面 `/media` 全 404） |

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

> **开放进程的密钥面收敛在同宿主形态下依然有效**（ADR-057 决策 7）：`open-gateway` 的
> `AppState` 中 `jwt_secret` / `mcp_secret_key` / `llm_pubkey_pem` 三者**均为 `None`**。
> 收敛的是**进程内存**，不是物理机——所以它不需要分机就能成立，这也是「同机即可」判断的依据之一。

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

## 5. 检查清单

### 5.1 当前形态（单机三进程）上线前核对

- [ ] `[open] host` 绑公网网卡 / `0.0.0.0`；`[gateway] host` 绑内网或 `127.0.0.1`
      （ADR-057 决策 8：让「不对公网开放」成为**配置层保证**，而非仅靠防火墙）
- [ ] `config.open.toml` **整体省略** `[gateway] jwt-secret` 键（省略 ≠ 置空串）
- [ ] 用完整 `config.toml` 试跑 `fac open-gateway`，确认**启动失败**且文案指向 ADR-057 决策 7
- [ ] open 进程的 snowflake `node_id` 与 gateway / worker 互不碰撞（`+16` 偏移，ADR-057 决策 11）
- [ ] open 与 Worker 的 `agent.workspace` 指向**同一目录**（决策 9，否则开放面 `/media` 全 404）
- [ ] open 与 worker 连**同一** Redis 实例、**同一** PG 库（决策 12）
- [ ] 发布顺序：先执行迁移 → 启内网 gateway → 管理员在 `/app-key` 签发第一把 key
      → 再启 open 进程 → `curl .../open/v1/health` 与一次带 key 的 `conversation/list` 验证
- [ ] TLS 由反代终结，HTTPS 可达后再放开外部流量
- [ ] 用 `fac gen-doc --profile open` 产出开放子集 spec 交付外部平台（open 进程**不挂** Swagger）

### 5.2 将来转多实例 / 分机的检查清单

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
