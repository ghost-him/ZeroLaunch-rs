---
description: Serde 序列化规范 — 必须用字段级 #[serde(rename)] 显式标注每个字段和 variant，禁止用 rename_all
condition: "#\\[serde\\(rename|rename_all|pub(\\([^)]*\\))? struct|pub(\\([^)]*\\))? enum"
scope: "tool:edit(src-tauri/src/commands/**), tool:write(src-tauri/src/commands/**), tool:edit(src-tauri/src/plugin_framework/**), tool:write(src-tauri/src/plugin_framework/**), tool:edit(src-tauri/src/cli_server/**), tool:write(src-tauri/src/cli_server/**), tool:edit(src-tauri/src/core/config/**), tool:write(src-tauri/src/core/config/**), tool:edit(crates/plugin-api/src/**), tool:write(crates/plugin-api/src/**), tool:edit(crates/plugin-protocol/src/**), tool:write(crates/plugin-protocol/src/**), tool:edit(src-tauri/src/plugin_market/**), tool:write(src-tauri/src/plugin_market/**)"
---

# Serde 序列化规范

IPC 类型 JSON 键名统一使用 **camelCase**，Rust 与 TypeScript 两侧 **必须** 一致。

> **例外**：配置存储类型（`builtin_plugin/config/` 的 Settings struct）的键名使用 **snake_case**（见 config-naming 规则），本规则仅约束跨 IPC 的类型。

## 字段级 rename 强制

- **必须** 使用字段级 `#[serde(rename = "xxx")]` 显式标注每个字段和 variant 的 JSON 键名。即使 Rust 字段名与 JSON 键名相同，也必须显式标注以保持风格统一和可读性。
- `rename_all` 在 externally tagged enum 上只会重命名 variant 标签名，**不会** 重命名 variant 内部的字段名，导致前后端字段名不一致。

**正确**：

```rust
#[derive(Serialize, Deserialize)]
pub enum MyEnum {
    // 1. 显式标注变体标签名
    #[serde(rename = "myVariant")]
    MyVariant {
        // 2. 显式标注变体内部的每一个字段
        #[serde(rename = "innerField")]
        inner_field: String,
        #[serde(rename = "count")]
        count: u32,
    },

    // 无内部字段的变体也需标注
    #[serde(rename = "unitVariant")]
    UnitVariant,
}
```

- enum unit variant 和 variant with fields 均需显式标注：variant 标签加 `#[serde(rename = "...")]`，有内部字段的 variant 还需对每个内部字段标注。

## 前后端同步

- 前端类型在 `bridge/contract.ts` / `bridge/commands.ts`（归属判据见 `frontend-type-safety` 规则）中 **必须** 与 Rust IPC 类型同步。IPC 类型源头除 `commands/` 外还包括 `plugin_framework/session_state.rs`（`SessionStateEvent` 等事件载荷，前端 `bridge/events.ts` 消费）、`core/config/models.rs`（配置 IPC 投影模型）与 `plugin_market/service.rs`（市场卡片元数据，经 `market_list`/`market_get_meta` 下发）——编辑这些文件时同样检查前端契约
- 新增/重命名 Rust IPC 类型字段时：**同一 commit** 中更新对应的前端类型声明（`bridge/contract.ts` 或 `bridge/commands.ts`）
