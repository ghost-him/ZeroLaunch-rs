---
description: 宁可全量重算也不要新增状态 — 需要「当前有哪些/该删谁」时读权威容器枚举过滤，禁止另存清单、差集或脏标记
condition:
  - '_ids\s*:\s*(RwLock|Mutex|Vec)'
  - '_keys\s*:\s*(RwLock|Mutex|Vec)'
  - '_callbacks\s*:\s*(RwLock|Mutex|Vec|HashSet|BTreeSet|DashSet|DashMap)'
  - 'registered_(ids|keys|callbacks|owners)'
  - 'previous_(ids|keys)'
  - 'stale_(ids|keys)'
  - 'is_dirty|needs_rebuild|invalidated'
scope:
  - 'tool:edit(**/*.rs)'
  - 'tool:write(**/*.rs)'
---

# 宁可重算，不要新增状态

你正在为「少算一次」而新增状态：并行记录成员（`*_ids` / `*_keys` / `*_callbacks` / `registered_*` / `previous_*`）、增量差集、脏标记（`is_dirty` / `needs_rebuild`）。

集合的当前内容就是权威事实（`map.keys()` / `iter()`）。需要知道「当前有哪些」「该删谁」时，读权威容器 → 过滤 → 删除（重算）；禁止为同一事实再存一份记账字段。派生值缓存、差集列表、版本号比对同理。

✅ 读权威源，全量重填：

```rust
pub fn register_builtin_providers(&self, cm: &ConfigManager) {
    let openai = /* 每次重读配置 + 归一化 */;
    let ollama = /* 每次重读配置 */;
    self.providers.clear();
    self.register_provider(Arc::new(OpenAiCompatibleProvider::new(openai)));
    self.register_provider(Arc::new(OllamaProvider::new(ollama)));
}
```

❌ 另存清单做差值删除：

```rust
struct ModelManager {
    providers: DashMap<String, Arc<dyn ModelProvider>>,
    builtin_ids: RwLock<Vec<String>>, // ❌ 为「只删旧的」记上次注册的 id
}
```

❌ 回调归属另存键集：

```rust
struct HostApi {
    // 管理器已按 {plugin_id}:{id} 保存回调，键集可枚举
    hotkey_callbacks: DashSet<String>, // ❌ 归属无需另存
}
```

✅ 让权威容器支持按条件删除：

```rust
fn unregister_callbacks_with_prefix(&self, prefix: &str) {
    self.callbacks.retain(|id, _| !id.starts_with(prefix));
}
```

## 例外

重算的前提是可重复执行。以下情况允许保留状态，且 MUST 在字段注释写明理由与失效点：

1. 不可枚举：拿不到当前全集（只有变更事件、没有全量快照）。
2. 副作用不可重放：重算会重复启动进程、发网络请求、写用户可见文件。
3. 外部写入者：清空会删掉别人的条目 → 优先分域存放，禁止用 id 记账区分归属。
4. 重算已在热路径：缓存即副本，必须说明失效点与触发者。
