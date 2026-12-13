---
description: 规则与技能的唯一权威在 .omp/ — 新增或改动规则/技能后 MUST 重跑 node utils/sync-agents-view.mjs 同步 通用视图层，NEVER 直接编辑 .agents/ 生成物
condition: ".*"
scope: "tool:edit(.omp/rules/**), tool:write(.omp/rules/**), tool:edit(.omp/skills/**/SKILL.md), tool:write(.omp/skills/**/SKILL.md), tool:edit(.omp/RULES.md), tool:write(.omp/RULES.md), tool:edit(.omp/AGENTS.md), tool:write(.omp/AGENTS.md), tool:edit(.agents/**/*.md), tool:write(.agents/**/*.md)"
---

# 规则与技能改动流程：先改 `.omp/`，再同步 `.agents/`

你正在新增或改动规则 / 技能，或正在编辑 `.agents/` 下的生成物。

## 唯一权威

`.omp/` 是规则与技能的**唯一权威源**：

- `.omp/RULES.md` — 粘性工程纪律（每轮注入）
- `.omp/rules/*.md` — TTSR 条件规则
- `.omp/AGENTS.md` — 项目导航
- `.omp/skills/<name>/SKILL.md` — 技能

`.agents/` **不是**第二份权威，它是 `utils/sync-agents-view.mjs` 从上述文件重算出来的 通用视图层（派生副本）。直接编辑它会在下次同步时被静默覆盖，改动必然丢失。

## 强制流程（新增或更改规则 / 技能时）

1. 只改 `.omp/` 里的对应文件。**NEVER** 把规则内容直接写进 `.agents/rules/`、`.agents/AGENTS.md` 或 `skills.json`。
2. 改完立即在仓库根目录执行：

   ```
   node utils/sync-agents-view.mjs
   ```

   脚本幂等、无第三方依赖、只重写自己生成的产物，检查输出的规则数 / 技能数与源文件一致即完成。该副本的**失效点**是权威源变更，**触发者**就是这一步——不跑脚本，Antigravity 侧看到的永远是旧规则。

## 规则正文只写约束本身

- 只写：约束结论、正例/反例、适用边界与例外。
- 不写：规则演化过程、历史背景、调查经过、经验教训、变更记录；需要追溯时查 Git 与 issue。
- 规则是给 agent 的执行指令，不是档案或设计文档。

## 两侧如何生效

- 规则与 `AGENTS.md`：脚本生成 `.agents/rules/*.md`（`trigger: glob` 及其 `globs` 由原 TTSR `scope` 的括号内容推导）并重写 `.agents/AGENTS.md`。`.agents/rules/` 是 Antigravity 标准发现路径，flat scan 自动加载，无需 manifest；生成物带 `GENERATED` 标记，禁止手改。
- 技能：`SKILL.md` 是 agentskills.io 开放标准，`.agents/skills.json` 直接指向 `.omp/skills/`，无需转换；脚本重跑只是幂等兜底。新增 skill 时 `name` MUST 等于目录名。
- Antigravity 每轮重读 rules / skills，两侧都不需要重启。
- omp 侧：`.omp/config.yml` 的 `disabledProviders: [agents]` 使其只从 `.omp/` 发现规则、技能与上下文；native provider（100）优先级也高于 agents（70），同名规则天然去重，视图层不会被重复加载。

操作手册见 `add-rule`（新增规则）、`optimize-rules`（批量修正规则）；两者都把本同步步骤列为收尾动作。
