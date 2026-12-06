---
description: 宁可全量重算也不要新增状态 — 用重一点的 clear()+重填换掉缓存字段/差值字段/脏标记，能重算就不记账
condition:
  - '_ids\s*:\s*(RwLock|Mutex|Vec)'
  - '_keys\s*:\s*(RwLock|Mutex|Vec)'
  - 'registered_(ids|keys)'
  - 'previous_(ids|keys)'
  - 'stale_(ids|keys)'
  - 'is_dirty|needs_rebuild|invalidated'
scope:
  - 'tool:edit(**/*.rs)'
  - 'tool:write(**/*.rs)'
---

你正在为「少算一次」而新增状态：并行记录成员（`*_ids` / `*_keys` / `registered_*` / `previous_*`）、增量差集、脏标记（`is_dirty` / `needs_rebuild`）。

先按下面的取向判断。最后一节是历史用例，不是判据。

## 取向：状态是长期成本，重算是单次成本

| | 全量重算 | 保存状态做增量 |
|---|---|---|
| 付出 | 一次 O(n) 循环 / 一次重读 / 一次重建 | 新增字段 + 初始化 + 写入路径 + 失效路径 |
| 长期成本 | 0（无状态可失配） | 每个新字段都要被解释、被失效、被测试 |
| 出错形态 | 慢一点 | 状态与事实不一致，且只在特定顺序下暴露 |

**判据：两者都要付出时，选重算。**

允许全量重算的代码「更重」：多循环一遍、多构造一次、多读一次权威源、多算一个派生值，都是可接受的价格。**禁止**为了省下这一次重算而新增变量——那是用一次性 CPU 换成永久的维护面与失配面。

变量的成本不会随使用频率下降；重算的成本每次都可预测、可测量、可归零（把 n 降下来即可）。

## 具体形态

**要做的**：读权威源 → 清空 → 按权威源重填。

```rust
pub fn register_builtin_providers(&self, cm: &ConfigManager) {
    let openai = /* 每次重读配置 + 归一化 */;
    let ollama = /* 每次重读配置 */;
    self.providers.clear();
    self.register_provider(Arc::new(OpenAiCompatibleProvider::new(openai)));
    self.register_provider(Arc::new(OllamaProvider::new(ollama)));
}
```

**不要做的**：为少算一次而加字段。

```rust
struct ModelManager {
    providers: DashMap<String, Arc<dyn ModelProvider>>,
    builtin_ids: RwLock<Vec<String>>,   // ❌ 为「按差值删」而新增的状态
}
```

同样的拒绝适用于：派生值缓存、差集列表、脏标记、版本号比对、增量索引。

## 这条取向为什么在多数情况下成立

集合的当前内容本身已是权威事实（`map.keys()`）。再存「上次是谁」，就多一个写入者：集合写一次、记账写一次，两者靠「重建时同步」弥合 → 影子副本 + 补偿同步，属于数据流纪律的明确反例。

而删除过期成员其实不需要历史清单，需要的是**当前应该有哪些**——重扫权威源即得。所以「加一个字段来算出该删谁」这个需求，在能重算的前提下是被自造的。

## 例外：什么时候才允许加状态

重算的前提是**可重复执行**。以下情况重算有真实代价，才允许保留状态，且 MUST 在字段注释写明理由与失效点：

1. **不可枚举**：重扫无法得出当前全集（如只拿到变更事件、拿不到全量快照）。
2. **副作用不可重放**：重算会重复启动进程、发网络请求、写用户可见的文件。
3. **外部写入者需要保留**：集合里还有别人 `insert` 的条目，清空会删掉别人的东西 → 正解优先是**分域存放**（内置一份、外部一份）或让外部经事件重注册；**禁止**用 id 记账区分「哪些是我的」来绕开所有权问题。
4. **重算已在热路径上**：每次查询都重算会超出可接受延迟。此时缓存即副本，MUST 说明失效点与触发者；答不出失效点 → 按影子副本人处理，仍然删掉。

这些例外之外的「为了省一次全量」都不成立。

---

## 附录：历史用例

原理在本仓库的发生记录，供识别同类模式，**不构成额外规则**。

**2026-12 · `ModelManager` 的 provider 表（issue #109 修复）**

- 背景：OpenAI 兼容提供方的 id 从常量 `openai` 改为配置里的厂商标识（`deepseek` / `moonshot` / `custom-label`…），切换厂商后旧 key 需要消失。
- 初版为了「只删旧的、不动插件的」，加了 `builtin_ids: RwLock<Vec<String>>` 记上次注册的 id，重建时 `drain(..)` 逐个 `remove()` —— 典型「为少一次全量而加状态」。
- 核查后的事实：`register_provider` 调用方只有 `register_builtin_providers` 与测试；第三方插件的模型能力走 `host/model.*` RPC，从不注册 provider。**「需要保留别人的条目」这个前提是虚构的**，全量重填一直可用。
- 结论：删字段，改 `providers.clear()` + 重挂两个内置 provider；顺带删掉零调用的 `unregister_provider()`。代码更直白，残留旧 key 的路径被彻底消除。
- 教训：先核实「重算真的不可行吗」，多数时候那句「不能全清」只是假设。核实成本远低于长期养一个状态字段。
