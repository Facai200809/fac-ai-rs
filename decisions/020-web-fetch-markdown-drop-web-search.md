# ADR-020：Web Fetch Markdown 化并删除 Web Search

> **状态**：Accepted
> **日期**：2026-08-13
> **关联决策**：ADR-019（Web Structure 结构提取工具）、ADR-009（MCP 扩展层）

---

## 背景与问题

- `web_search` 自实现以来一直是占位实现（`call()` 返回「搜索功能待集成」），从未真正接入任何搜索服务，却需要 `search-api-key` 配置项与条件注册逻辑。保留一个死占位工具不仅无价值，还会误导 LLM 调用一个实际不可用的搜索能力。
- `web_fetch` 当前用正则剥 HTML 标签成纯文本（`strip_html`），质量差：剥标签会丢失标题层级、链接、代码块、表格、列表等结构语义，且输出截断到 10KB。作为「读正文」工具，其信息密度与可读性都不足。
- 引入 `web_structure`（ADR-019）后，工具职责已可分工：`web_structure` 负责「看结构写爬虫」，`run_script` 负责「执行爬虫」。`web_fetch` 应回归「读正文」定位，需要把 HTML 高质量地转成 LLM 友好的 Markdown，而非正则剥标签。

## 决策

1. **删除 `web_search` 工具**：移除 `WebSearchTool`、`search-api-key` 配置项及其条件注册逻辑。
2. **优化 `web_fetch` 工具**：当目标内容为 HTML 时，复用 `web_structure` 的 `scraper` 解析管线，但**不做文本裁剪、不做重复折叠**，只做「HTML → Markdown」格式压缩，完整保留正文与结构；输出上限 **200k（约 200KB）**，超限时返回一行提示：
   > 目标过大超限，请根据 web_structure 信息编写爬虫提取数据到 json 后再按需使用！
3. **模块归并：`structure/` 更名 `web/`，`web_fetch` 并入 `web` 模块**：`web_structure` 与（改造后的）`web_fetch` 存在骨架级复用——fetch 脚手架（30s 超时 + 协议校验 + 5MB 上限）、`direct_text` 直接文本提取、忽略标签常量、`scraper` 解析骨架。归并后两者共居 `web/` 模块共享这些工具；原 `search` 模块在 `web_search` 删除、`web_fetch` 迁出后整体删除。

备选方案对比：

| 决策点 | 备选 | 结论 |
|--------|------|------|
| web_search | 保留占位 | 放弃：死代码误导 LLM，无实际能力 |
| | 删除，搜索需求走 MCP 扩展层 | 采纳 |
| web_fetch 正文转换 | 正则剥标签（现状） | 放弃：丢结构、丢链接/代码块/表格，质量差 |
| | HTML → Markdown 完整转换（不折叠不裁剪） | 采纳：保结构、LLM 友好，复用 scraper |
| | 复用 web_structure 折叠结构输出 | 放弃：折叠/裁剪会丢正文，与「读正文」职责冲突 |

## 理由

1. **web_search 是死占位，删除即止损**：从未实现、需额外配置、误导模型。项目已有 MCP 扩展层（ADR-009），未来确有搜索需求时接入现成搜索 MCP 即可，无需内置占位。
2. **web_fetch 的「读正文」定位需要高质量 Markdown**：正则剥标签把「保结构、保链接、保代码块」这些 LLM 最需要的信息全丢了；Markdown 转换在压缩格式的同时保留语义结构。
3. **复用 scraper 解析管线，不另起炉灶**：`web_structure` 已引入 `scraper`（ADR-019），`web_fetch` 复用同一解析器，避免两套 HTML 解析实现（复用优先，coding-rule §8）。
4. **不折叠、不裁剪是职责正交的必然**：`web_structure` 输出「结构」（折叠 + 截断示例），`web_fetch` 输出「正文」（完整内容）；若 web_fetch 也折叠/裁剪，等于把两个工具合并成一个，反而丢了「读完整正文」的能力。
5. **200k 上限 + 超限引导是 PaE 范式的兜底**：大页面正文不进上下文，超限提示明确引导 LLM 转向 `web_structure` + `run_script` 提取数据到 JSON 后再按需读，与「LLM 不读大数据」的核心哲学一致。
6. **模块归并消除重复，符合复用优先**：`direct_text`、fetch 脚手架、忽略标签、`scraper` 解析骨架在 `web_structure` 与 `web_fetch` 间重复；归并到单一 `web/` 模块后共享这些工具，避免两套抓取/解析实现散落（coding-rule §8 复用优先）。

## 正面后果

- 工具职责清晰三分：`web_structure`（看结构写爬虫）/ `web_fetch`（读正文）/ `run_script`（执行爬虫）。
- `web_fetch` 输出质量显著提升（Markdown 保结构、保链接、保代码块）。
- 减少配置面（删除 `search-api-key`）与死代码（删除占位 WebSearchTool）。

## 负面后果与缓解

- **失去联网搜索能力**：占位本无能力，无实际损失；未来通过 MCP 接入搜索服务恢复。
- **需实现 HTML → Markdown 转换器**：复杂度高于正则剥标签。缓解：基于 scraper 递归遍历 + 映射常用标签（标题/链接/图片/列表/代码块/表格/段落/引用），MVP 覆盖常用标签即可。
- **200k 上限下大页面仍可能超限**：属预期行为，超限提示引导 LLM 走「web_structure + run_script 提取」路径，避免上下文爆炸。
- **非 HTML 内容边界**：web_fetch 对非 HTML 内容（JSON/纯文本等）原样返回（同样受 200k 上限约束）；细节在计划阶段细化。

---

## 修订记录

| 日期 | 变更摘要 |
|------|---------|
| 2026-08-13 | 初次建档 |
| 2026-08-13 | 决策 3 新增「模块归并」：structure/ 更名 web/，web_fetch 并入 web 模块，删除 search 模块 |
| 2026-08-13 | 决策 1（删除 web_search）被 ADR-021 部分取代：web_search 以 SearXNG 后端重新引入 |
