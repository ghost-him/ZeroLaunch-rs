---
description: 第三方插件运行时规范：子进程 JSON-RPC 架构、协议、Manifest 校验、生命周期、RemoteComponent、CLI HTTP、zlplugin:// 协议
condition: "plugin/initialize|plugin/get_components|RemoteComponent|remote_component|zlplugin|Content-Length|JSON-RPC|PluginHostManager|host_handler|plugin_installer|plugin_install_local|manifest"
scope: "tool:read(crates/plugin-protocol/**), tool:edit(crates/plugin-protocol/**), tool:write(crates/plugin-protocol/**), tool:read(crates/plugin-host/**), tool:edit(crates/plugin-host/**), tool:write(crates/plugin-host/**), tool:read(crates/plugin-sdk-rust/**), tool:edit(crates/plugin-sdk-rust/**), tool:write(crates/plugin-sdk-rust/**), tool:read(src-tauri/src/plugin_framework/**), tool:edit(src-tauri/src/plugin_framework/**), tool:write(src-tauri/src/plugin_framework/**), tool:read(src-tauri/src/cli_server/**), tool:edit(src-tauri/src/cli_server/**), tool:write(src-tauri/src/cli_server/**), tool:read(src-tauri/src/commands/plugin.rs), tool:edit(src-tauri/src/commands/plugin.rs), tool:write(src-tauri/src/commands/plugin.rs), tool:read(crates/plugin-api/src/plugin/**), tool:edit(crates/plugin-api/src/plugin/**), tool:write(crates/plugin-api/src/plugin/**), tool:read(crates/plugin-api/src/host/**), tool:edit(crates/plugin-api/src/host/**), tool:write(crates/plugin-api/src/host/**)"
---

# 第三方插件运行时规范

## 架构概览

第三方插件以**子进程 + stdio JSON-RPC 2.0** 方式运行。宿主通过 `plugin-host` crate 管理子进程生命周期，通过 `RemoteComponent` 将 JSON-RPC 调用适配为 Plugin/DataSource/ActionExecutor trait。

**宿主侧入口**集中在 `src-tauri/src/plugin_framework/`：
- `manager.rs` — 第三方插件生命周期管理（加载、卸载、发现、崩溃恢复），唯一入口
- `host_handler.rs` — 反向 RPC 路由：将插件的 `host/*` RPC 调用分发到本地 `PluginHandle` 方法（子进程 spawn/健康监控/关闭归 `crates/plugin-host`）
- `plugin_installer.rs` — 插件安装/卸载逻辑（从 manager.rs 提取）
- `plugin_info.rs` — 插件信息类型
- `zlplugin_protocol.rs` — `zlplugin://` 自定义协议处理（原 `plugin_protocol_assets/` 已合并至此）

## 协议规范

- **传输帧**：LSP 风格 `Content-Length: N\r\n\r\n{json}` 帧，编码 UTF-8。编解码实现在 `crates/plugin-protocol/src/codec.rs`（由 plugin-host 和 plugin-sdk-rust 共享）
- **双工**：宿主→插件（`plugin/*` 命名空间）和 插件→宿主（`host/*` 命名空间）均可发起 RPC
- **握手**：`plugin/initialize` 返回的 `InitializeResult` **只**含 `protocolVersion`；插件级元数据不经 RPC 上报（宿主从清单构造），插件进程只上报组件级描述符
- **超时**：query / execute_action 默认 30s，其他 5s
- **错误码**：遵循 JSON-RPC 2.0 标准码 + 自定义码（-32000 ~ -32003）
- **同 major 内演进**：`host/*` 只允许新增方法；插件把 `host()` 调用失败（`METHOD_NOT_FOUND`）当可恢复错误处理。加载期只有协议 major 闸门，无宿主版本下限校验

## Manifest 校验

加载时 **必须** 校验：
1. `plugin.id` 符合反向域名正则
2. `plugin.version` 符合 SemVer
3. `runtime.command` 文件存在
4. `components.provides` 至少 1 项且在已知集合内

`[plugin]` 段是插件级元数据的**唯一声明处**：`id`/`name`/`version`/`description`/`author`/`mode`（`inline`/`panel`）/
`triggerKeywords`/`supportedOs`/`priority` 为 **必填**（缺一即 manifest 解析失败、插件加载失败），`hotkey` 可选；
`triggerDescription` 可选 —— 无触发词、判定由 `Plugin::match_query` 自定义实现的行内插件（如网址/路径形态检测器）
**应当** 在此用一句自然语言说明满足什么形态的输入会被命中（如「输入形如网址时自动命中」），
宿主仅把它透传到设置页展示（解释该插件为何没有触发词），不参与路由判定。
`triggerExample` 可选 —— 一条用户可直接照抄的完整输入（如 `= 1+1`、`fy hello`），
**按用户实际键入的内容填写**，不要为满足宿主提交规则自行补尾随空格：宿主在投影 `PluginInfo` 时按路由规则补全
（行内且无触发词的形态检测器示例会补一个尾随空格，其余原样保留），设置页据此展示与复制。
schema 用 `PluginMode` 枚举，取值非法同样解析失败。宿主解析清单后**直接构造**插件级元数据（`PluginMetadata`，
图标取 `[icon]` 段），**不向插件进程索取**——协议中没有 `plugin/get_metadata` 方法，插件进程侧无需实现
`Plugin::metadata()`（宿主侧方法，有默认实现，返回值宿主不读）。

行内插件（`mode = "inline"`）的查询接管判定只有一条路径：宿主在路由阶段调用插件的 `plugin/match_query`
（SDK：`Plugin::match_query(&self, raw_query: &str, declared_trigger_keywords: &[String]) -> bool`）。
**默认实现即框架的关键词判定**（触发表命中「触发词 + 空格 + 内容」时返回 `true`，与宿主共用同一份实现），
因此不覆盖该方法的插件行为与旧版关键词路由完全一致；需要自定义判定的插件覆盖该方法即可（如形态检测器）。
契约：该判定每次按键执行，**必须快速且不涉及 IO/网络**（存在性/可达性判定放 `query()`）；宿主仅在输入
含空格时发起判定；旧 SDK 未实现该方法（`METHOD_NOT_FOUND`）时宿主用同一份关键词判定兜底，其他失败/超时按不命中处理。

## 子进程生命周期

- **spawn**：启动子进程 → `plugin/initialize` 握手 → `plugin/get_components`（组件级描述符；插件级元数据已由宿主在加载前从 manifest 构造）
- **健康监控**：watchdog task 检测退出，`auto_restart=true` 时自动重启，上限 `max_restart`
  - **系统关机/注销不算崩溃**：退出码 `0x40010004`（DBG_TERMINATE_PROCESS）记为已停止，不触发重启——关机过程中重新拉起 exe 会弹出以插件名为标题的加载错误框
  - **崩溃即解注册**：`on_crash` 回调第一步解注册插件组件（CM/SR），因此重启预检时插件自身组件已不在数据源中，无需豁免集即可避免自碰撞
  - 放弃重启（max_restart 超限 / 冲突 / spawn / discover 失败）时直接清理已 spawn 的进程，组件已随崩溃解注册、无需额外清理
- **优雅关闭**：退出钩子经统一入口 `Plugin::on_shutdown` 执行——应用退出由 src-tauri 遍历插件注册表调用（远端适配器内部转 `plugin/shutdown` RPC，3s 上限），卸载/重载/卸载安装由 plugin-host `teardown` 调用；随后关闭 stdin 发 EOF 驱动 SDK 进程退出 → 等 watchdog 完成 → 超时强杀（taskkill）兜底。`PluginProcess::shutdown` 只负责关进程，不再发送钩子
- **stderr 日志**：收集到 `plugin-logs/<plugin-id>.log`

## RemoteComponent

- 每个远程组件对应一个 `RemoteComponent`，将 trait 方法翻译为 JSON-RPC 调用
- `Configurable` trait 已支持 async（`#[async_trait]`），`execute_config_action` 使用直接 `.await` 调用 RPC；`validate_settings` / `apply_settings` 仍保持同步，通过 `block_on` 桥接异步 RPC
- Schema / settings / actions 在加载时一次性拉取并缓存

## HostDispatch（反向调用）

- 插件通过 `host/*` RPC 调宿主 API
- 在 src-tauri 侧由 `plugin_framework/host_handler.rs` 实现 `HostCallHandler` trait，路由到 `PluginHandle` 方法
- `host/resource.*` 调用 **必须** 校验 `plugin_id` 命名空间

## CLI HTTP 服务器

- 监听 `127.0.0.1:0`（随机端口），Bearer token 认证
- 启停由 `general-config` 的 `enable_cli_server` 控制（默认启用）：`cli_server::apply_enabled` 唯一入口，启动与设置变更即时生效（停用保留 token 文件）
- Token 持久化到 `cli-token.json`
- 路由前缀 `/v1`，共享 plugin-api 数据模型
- **只读约束**：CLI HTTP API **仅** 提供只读查询端点（`zl query`）。可写端点已移除。新增端点也 **必须** 保持只读

## 自定义协议 zlplugin://

- 处理入口：`src-tauri/src/plugin_framework/zlplugin_protocol.rs`
- 仅允许 `ui/` 子路径
- **必须** canonicalize 后校验在 plugin 目录内（防路径遍历）
- MIME 推断基于文件扩展名

## 新增 crate 时的注意事项

- `plugin-protocol` **只** 依赖 plugin-api + serde/thiserror/toml/semver，**禁止** 引入 tokio
- `plugin-host` 依赖 plugin-api + plugin-protocol，**禁止** 直接依赖 src-tauri
- `plugin-sdk-rust` 依赖 plugin-api + plugin-protocol，**禁止** 依赖 plugin-host

## 第三方插件开发约束

- 插件可声明实现 Plugin / DataSource / ActionExecutor / SearchEngine / ScoreBooster / KeywordOptimizer / KeywordInjector（搜索流水线组件与内置完全对等）
- 插件进程只声明**组件级**描述符（`plugin/get_components`：组件 id / 名称 / 描述 / 类型 / 优先级，来源是插件里的 `ComponentCore`）；**插件级**元数据一律由宿主从 `manifest.toml` 的 `[plugin]` / `[icon]` 段构造，插件代码不声明、不上报，组件 kind 也不再携带 triggerKeywords
- Rust 插件推荐使用 `zerolaunch-plugin-sdk-rust`
- 全权限模式（无权限模型），但 resource 操作强制 plugin_id 命名空间隔离
