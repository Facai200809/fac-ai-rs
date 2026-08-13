# ADR-019：Web Structure 结构提取工具

> **状态**：Accepted
> **日期**：2026-08-13
> **关联决策**：ADR-008（Skill 扩展层，同属工具扩展面）、ADR-009（MCP 扩展层，同属工具扩展面）

---

## 背景与问题

- 联网抓取/搜索场景下，传统「抓全文 → 塞 Prompt」方案在页面变多时让上下文线性爆炸，截断又丢失信息。
- 项目已有 `run_script`（Deno 沙箱，可跑 LLM 生成的爬虫）、`web_fetch`（正则剥标签成纯文本）、`http_request`（受限 HTTP），但缺少「结构提取」这一环——让 LLM 在不读业务数据的前提下，仅据页面结构写出爬虫代码（Program-aided Extraction，PaE）。
- 对话中已产出结构提取工具的原型（`structure.ts`，Deno + cheerio），核心算法（签名比对重复折叠 + Markdown 化）已验证可行。
- 需要决策：这个「结构提取」能力以何种形态落到 FacAI 项目。

## 决策

新增 **Rust 原生内置工具 `web_structure`**，将 `structure.ts` 等价移植为 Rust，作为「结构下行」的第一环，与既有 `run_script`（代码下行 + 数据旁路）构成 PaE 闭环。

| 决策点 | 内容 |
|--------|------|
| 1. 实现语言 | 原生 Rust 内置工具，不借道 Deno 跑 `structure.ts` |
| 2. HTML 解析库 | `scraper`（html5ever + selectors），API 与 cheerio 一一对应 |
| 3. 工具形态 | URL 抓取式（内部 fetch），非 HTML 输入式 |
| 4. 输出格式 | Markdown（非 JSON） |
| 5. 与 web_fetch 关系 | 独立并存，不替换（web_fetch 取正文，web_structure 取结构） |
| 6. 重复折叠算法 | 签名比对 + 连续分组，O(n)（签名预计算） |

备选方案对比：

| 备选方案 | 优点 | 缺点 | 结论 |
|---------|------|------|------|
| Rust 内置工具 + scraper（采纳） | 平台固定能力走 Tool 统一管线；无外部进程；复用 reqwest/截断；易单测 | 需引入 HTML 解析依赖 | 采纳 |
| 复用 Deno 跑 structure.ts | 零移植成本 | 平台能力被塞进沙箱脚本，违反定位；多一次 Deno 冷启动；无法走 Rust 侧统一约束 | 放弃 |
| 改造 web_fetch 输出结构 | 复用既有工具 | 与「取正文」语义混淆，description/schema 被污染，LLM 无法区分用途 | 放弃 |
| HTML 输入式（LLM 传 HTML） | 纯函数、复用简单 | LLM 必须先拿到原始 HTML，而 web_fetch 已截断/剥标签，拿不到 | 放弃 |

## 理由

1. **结构提取是平台固定能力，不是模型现写代码**：爬虫脚本由模型现写、跑在 Deno 沙箱（动态、可沙箱化）；结构工具则是确定性算法，用 Rust 实现可纳入 `Tool` trait 统一注册/注入/审计，不占沙箱、无冷启动。
2. **scraper 是移植成本最低的选择**：其 `ElementRef` 遍历模型与 cheerio 的 `$el.contents()/children()/attr()` 一一对应，签名/折叠/渲染逻辑可直接平移，且为 Rust 生态最成熟的 DOM 解析库。
3. **URL 抓取式避免「上下文爆炸」回潮**：若让 LLM 传 HTML 输入，等于要求 LLM 先持有整页 HTML，与 PaE 初衷矛盾；工具内部 fetch 使 HTML 永不进入上下文。
4. **Markdown 优于 JSON**：无引号/括号/逗号等格式 token，且 LLM 对 Markdown 结构理解天然优于 JSON schema（训练数据中 Markdown 文档远多于 JSON schema）。
5. **与 web_fetch 职责正交，必须并存**：web_fetch 供「取证/读内容」，web_structure 供「写爬虫看结构」；混在一个工具会让模型无法区分语义。
6. **签名比对折叠是最优去重手段**：不依赖 `<ul>/<ol>` 语义标签，覆盖 div 堆叠卡片、表格行、评论流、分页器等形态，并保留 `count` 供模型写批量/翻页逻辑。

## 正面后果

- 补齐 PaE 闭环的第一环：`web_structure`（结构下行）→ `run_script`（代码下行 + 数据旁路）→ `read_data`（抽样校验），LLM 全程零接触业务数据。
- 原始 HTML 几万 token 压缩为百级 token 结构，上下文成本与幻觉风险同步降低。
- 纯函数核心（`html_to_structure`）可脱离网络单测，质量可保证、算法可审计。

## 负面后果与缓解

- **新增 HTML 解析依赖（scraper）**：引入 html5ever 依赖树。缓解：scraper 为 Rust 生态事实标准、维护活跃，与 coding-rule §8 复用优先一致。
- **SSRF 风险**：抓取任意 URL。缓解：一期对齐 web_fetch（开放抓取），因只回传结构、不回传正文而风险显著降低；后续可复用 http_request 的域名白名单模式收敛。
- **双重抓取**：结构（Rust）与数据（Deno 爬虫）各拉一次目标页，动态/反爬页可能不一致。缓解：静态页等价；原始 HTML 落盘缓存作为后续演进项。
- **服务端渲染局限**：SPA / Shadow DOM / 需交互的页面不覆盖。缓解：明确划为一期边界，二期评估 Playwright 预渲染。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-13 | 初次建档（依据 docs/design/web-structure-方案设计.md） |
