---
description: PluginHandle 回调 ID 规范 — ID 自动被 plugin_id 前缀化（宿主 impl PluginHost 处执行），禁止手动添加前缀，插件自身注销在 on_settings_changed 或 drop 时，卸载由宿主按前缀回收
condition: "register_hotkey_callback|register_callback|unregister_callback|callback_id"
scope: "tool:edit(src-tauri/src/**), tool:write(src-tauri/src/**), tool:edit(crates/plugin-api/src/**), tool:write(crates/plugin-api/src/**)"
---

# PluginHandle 回调 ID 规范

- 通过 PluginHandle 注册回调时，ID 自动被 plugin_id 前缀化（如 `"core:search_bar_toggle"`）；前缀化在宿主 `PluginHost` 实现（`HostApi` / 测试桩 `MockPluginHost`）内部执行——委托方（PluginHandle）传入 plugin_id 与原始 ID，宿主拼装 `"{plugin_id}:{id}"`。**必须** 避免手动添加前缀
- 插件自身注销：回调注销 **必须** 在 `on_settings_changed()` 或组件 drop 时执行
- 插件卸载/崩溃：宿主 `detach_event_sink` 在句柄注销前调用 `HostApi::unregister_plugin_callbacks(plugin_id)`，按 `{plugin_id}:` 前缀回收该插件的全部推送回调（幂等，不影响其他插件与主程序回键）
