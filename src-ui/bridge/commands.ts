import { invoke } from '@tauri-apps/api/core'
import { open, save } from '@tauri-apps/plugin-dialog'
import { open as shellOpen } from '@tauri-apps/plugin-shell'
import type { BridgeQueryResponse, ConfirmRequest, ConfirmResponse, ComponentInfo, ComponentSchema, ConfigActionDef, ConfigActionPayload, QueryPayload, SearchTimingResult, IndexTimingResult, SearchDetailItem, PluginTranslationCatalog, ExcludeOptions, ExcludeCandidatePayload, HelpHit, HelpAnswer, HelpMessage, HelpNavigation, AgentTrace, PinCandidatePayload, ExecutePinnedPayload, SearchAccuracySnapshot } from './contract'
export interface BridgeError {
  code: string
  message: string
  details: unknown | null
  componentId: string | null
  traceId: string
}

let onError: ((error: BridgeError) => void) | null = null

export function registerErrorHandler(handler: (error: BridgeError) => void) {
  onError = handler
}

function tryExtractBridgeError(e: unknown): BridgeError {
  if (typeof e === 'object' && e !== null && 'code' in e && 'message' in e) {
    return e as BridgeError
  }
  return {
    code: 'INTERNAL_ERROR',
    message: typeof e === 'string' ? e : String(e),
    traceId: '',
    details: null,
    componentId: null,
  }
}

async function invokeCommand<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args)
  } catch (e) {
    const error = tryExtractBridgeError(e)
    onError?.(error)
    throw error
  }
}

// ---- 搜索 & 会话 ----

/**
 * 发起查询。
 * @param confirm 是否由用户显式确认（Enter）触发：false=预览/路由查询（OnEnter 模式返回 ready），true=确认查询（OnEnter 模式执行动作）。
 */
/**
 * 通用查询（含沉浸式面板数据通道）。
 * `panelPluginId`：面板内输入查询时显式指定目标插件（后端直调其 query()，
 * QueryChannel::Panel 只读辅助路径，不经触发词路由、不改写会话）；
 * 省略时走统一路由（触发词/默认搜索）。
 */
export function bridgeQuery(
  rawQuery: string,
  confirm: boolean,
  panelPluginId?: string,
): Promise<BridgeQueryResponse> {
  const payload: QueryPayload = {
    rawQuery,
    confirm,
    panelPluginId: panelPluginId ?? null,
  }
  return invokeCommand<BridgeQueryResponse>('bridge_query', { payload })
}

export function bridgeConfirm(payload: ConfirmRequest): Promise<ConfirmResponse> {
  return invokeCommand<ConfirmResponse>('bridge_confirm', { payload })
}

/** 固定候选项到固定面板（右键「固定到面板」）：去重，同目标返回既有下标。返回固定项下标。 */
export function bridgePinCandidate(payload: PinCandidatePayload): Promise<number> {
  return invokeCommand<number>('bridge_pin_candidate', { payload })
}

/** 执行固定项（固定面板磁贴点击）：name/target 为面板下发快照，变化时后端拒绝执行。 */
export function bridgeExecutePinned(payload: ExecutePinnedPayload): Promise<void> {
  return invokeCommand<void>('bridge_execute_pinned', { payload })
}

/** 取消固定（固定面板磁贴右键菜单）：按下标移除条目。返回剩余条目数。 */
export function bridgeUnpinPinned(index: number): Promise<number> {
  return invokeCommand<number>('bridge_unpin_pinned', { index })
}

/** 固定项排序（固定面板拖拽排序）：将 from 下标条目移动到 to 下标处。返回剩余条目数。 */
export function bridgeMovePinned(from: number, to: number): Promise<number> {
  return invokeCommand<number>('bridge_move_pinned', { from, to })
}

export function bridgeWake(): Promise<void> {
  return invokeCommand<void>('bridge_wake')
}

export function bridgeRefreshCandidates(): Promise<number> {
  return invokeCommand<number>('bridge_refresh_candidates')
}

/** 候选项可用的隐藏方式取值（右键「不再显示」面板展示用，由后端从候选项推导）。 */
export function bridgeExcludeOptions(candidateId: number, candidateGeneration: number): Promise<ExcludeOptions> {
  return invokeCommand<ExcludeOptions>('bridge_exclude_options', { candidateId, candidateGeneration })
}

/** 隐藏候选项（右键「不再显示」）：后端按所选方式追加排除规则并重建候选缓存。 */
export function bridgeExcludeCandidate(payload: ExcludeCandidatePayload): Promise<void> {
  return invokeCommand<void>('bridge_exclude_candidate', { payload })
}

export function bridgeGetSystemTheme(): Promise<string> {
  return invokeCommand<string>('bridge_get_system_theme')
}

export function bridgeHideWindow(): Promise<void> {
  return invokeCommand<void>('bridge_hide_window')
}

/**
 * 懒创建设置窗口（已存在时直接复用），窗口保持隐藏。
 * 调用方随后按鼠标所在显示器定位并显示。
 */
export function bridgeEnsureSettingsWindow(): Promise<void> {
  return invokeCommand<void>('bridge_ensure_settings_window')
}


// ---- 配置管理 ----

export function configGetVersion(): Promise<string> {
  return invokeCommand<string>('config_get_version')
}

export function configGetAllComponents(): Promise<ComponentInfo[]> {
  return invokeCommand<ComponentInfo[]>('config_get_all_components')
}

export function configGetSchema(componentId: string): Promise<ComponentSchema> {
  return invokeCommand<ComponentSchema>('config_get_schema', { componentId })
}

export function configGetSettings(componentId: string): Promise<unknown> {
  return invokeCommand<unknown>('config_get_settings', { componentId })
}

export function configApplySettings(componentId: string, settings: unknown): Promise<void> {
  return invokeCommand<void>('config_apply_settings', { componentId, settings })
}

export function configResetSettings(componentId: string): Promise<void> {
  return invokeCommand<void>('config_reset_settings', { componentId })
}

export function configSetEnabled(componentId: string, enabled: boolean): Promise<void> {
  return invokeCommand<void>('config_set_enabled', { componentId, enabled })
}

export function configGetActions(componentId: string): Promise<ConfigActionDef[]> {
  return invokeCommand<ConfigActionDef[]>('config_get_actions', { componentId })
}

export function configExecuteAction(
  componentId: string,
  action: string,
  params?: unknown,
): Promise<unknown> {
  const payload: ConfigActionPayload = { componentId, action, params }
  return invokeCommand<unknown>('config_execute_action', { payload })
}

// ---- 资源管理 ----

export function resourceGet(resourceId: string): Promise<string> {
  return invokeCommand<string>('resource_get', { resourceId })
}

export function resourceUpload(filePath: string, resourceId: string, maxSize?: number): Promise<string> {
  return invokeCommand<string>('resource_upload', { payload: { filePath, resourceId, maxSize } })
}

// ---- Plugin Inspector ----

export function inspectorGetState(): Promise<import('./contract').InspectorStateResponse> {
  return invokeCommand('inspector_get_state')
}

// ---- Third-Party Plugin Management ----

/** 插件运行状态（对应后端 PluginRuntimeState，snake_case 序列化）。 */
export type PluginRuntimeState =
  | 'starting'
  | 'running'
  | 'stopped'
  | 'crashed'
  | 'error'
  | 'unknown'

/** 插件触发方式：关键词与动态说明互斥（对应后端 PluginTrigger 枚举）。 */
export type PluginTrigger =
  | { kind: 'keywords'; keywords: string[] }
  | { kind: 'description'; description: string }
  | { kind: 'none' }

export interface PluginInfo {
  pluginId: string
  name: string
  version: string
  description: string
  author: string
  state: PluginRuntimeState
  enabled: boolean
  /** 插件种类：内置或第三方（内置条目由后端 plugin_list 合并填充）。 */
  kind: 'builtin' | 'third-party'
  priority: number
  /** 可卸载（仅磁盘安装的第三方插件）。 */
  canUninstall: boolean
  /** 可重载（仅磁盘安装的第三方插件）。 */
  canReload: boolean
  /** 可查看进程日志（仅第三方插件有子进程）。 */
  canViewLogs: boolean
  /** 可切换启用态（未加载的第三方插件无组件可写）。 */
  canToggle: boolean
  /** 触发方式：关键词 / 动态说明 / 无（互斥）。 */
  trigger: PluginTrigger
  /** 完整输入示例（可空），设置页插件条目直接展示。 */
  triggerExample: string | null
  /** 全局唤醒快捷键（如 "Ctrl+E"）：非 null = 声明热键唤醒；null = 未声明。形态判定以 mode 为准。 */
  hotkey: string | null
  /** 插件显示图标（data URL，如 "data:image/png;base64,..."），null 表示无图标。 */
  icon: string | null
  /** 插件形态：'inline' = 行内插件；'panel' = 独立插件（候选/热键唤出，接管搜索窗口）。 */
  mode: 'inline' | 'panel'
}

/**
 * 弹出 .zip 文件选择框（第三方插件安装用）。
 * 注意：tauri-plugin-dialog 的 directory 模式忽略 filters（Windows 文件夹选择器不可选文件），
 * 文件与目录选择必须拆成两个入口。
 * @param filterLabel 文件过滤器的显示名称（由调用方传入 i18n 文案）
 * @returns 选中的路径；用户取消时为 null
 */
export function pickPluginZip(filterLabel: string): Promise<string | null> {
  return open({
    multiple: false,
    directory: false,
    filters: [{ name: filterLabel, extensions: ['zip'] }],
  })
}

/**
 * 弹出插件目录选择框（第三方插件安装用，开发期未打包插件）。
 * @param filterLabel 对话框标题文案（由调用方传入 i18n 文案）
 * @returns 选中的目录；用户取消时为 null
 */
export function pickPluginDir(filterLabel: string): Promise<string | null> {
  return open({
    multiple: false,
    directory: true,
    title: filterLabel,
  })
}

/**
 * 弹出日志压缩包保存对话框。
 * 默认文件名固定为 zerolaunch-log.zip，用户可改目录与文件名。
 * @param filterLabel zip 过滤器名称（由调用方传入 i18n 文案）
 * @returns 选中的目标路径；用户取消时为 null
 */
export function pickLogArchivePath(filterLabel: string): Promise<string | null> {
  return save({
    defaultPath: 'zerolaunch-log.zip',
    filters: [{ name: filterLabel, extensions: ['zip'] }],
  })
}

/**
 * 将当前日志目录打包为 zip 写入指定路径（读取日志与压缩由后端完成）。
 * @param destPath 保存对话框返回的目标路径
 */
export function exportLogs(destPath: string): Promise<void> {
  return invokeCommand<void>('export_logs', { destPath })
}

/**
 * 前端错误上报载荷（对应 Rust `FrontendErrorPayload`）。
 * 字段名与后端 `#[serde(rename)]` 逐字对齐。
 */
export interface FrontendErrorReport {
  /** 错误来源（窗口 / 模块），如 search-window、settings-window。 */
  scope: string
  /** 错误消息（前端截断到 2000 字符）。 */
  message: string
  /** 错误堆栈；省略表示没有可用堆栈。 */
  stack?: string
  /** 触发错误的页面/脚本地址；省略表示未知。 */
  url?: string
}

/**
 * 上报一条前端错误到后端日志（release 下 WebView2 控制台不可见）。
 * 直接走 `invoke`：上报失败不应触发全局错误提示或改变业务状态，由调用方吞掉。
 */
export function reportFrontendError(report: FrontendErrorReport): Promise<void> {
  return invoke<void>('report_frontend_error', { payload: report })
}

export function pluginList(): Promise<PluginInfo[]> {
  return invokeCommand<PluginInfo[]>('plugin_list')
}

/** 插件热键唤醒（前端驱动）：搜索栏唤起后前端匹配插件声明热键时调用。 */
export function bridgeWakePlugin(pluginId: string): Promise<void> {
  return invokeCommand<void>('bridge_wake_plugin', { pluginId })
}

export function pluginGetManifest(pluginId: string): Promise<unknown> {
  return invokeCommand<unknown>('plugin_get_manifest', { pluginId })
}

/** 第三方插件 manifest 的完整 JSON 形状（与 plugin-protocol Manifest 序列化结果一致）。
 *  可选段在 Rust 侧为 Option 且序列化恒为 null（无 skip_serializing_if），故此处用 `| null` 而非可选 `?:`。 */
export interface PluginManifest {
  plugin: {
    id: string
    name: string
    version: string
    description: string
    author: string
    /** 插件形态：inline = 触发词路由；panel = 候选项/热键唤醒 */
    mode: 'inline' | 'panel'
    hotkey: string | null
    triggerKeywords: string[]
    /** 动态触发说明：无触发词时说明满足什么输入会被命中（manifest 可空）。 */
    triggerDescription: string | null
    /** 完整输入示例（manifest 可空），设置页展示。 */
    triggerExample: string | null
    supportedOs: string[]
    priority: number
    homepage: string | null
    license: string | null
  }
  runtime: {
    command: string
    args: string[]
    startupTimeout: number
    autoRestart: boolean
    maxRestart: number
  }
  components: {
    provides: string[]
  }
  ui: {
    panelEntry: string | null
    settingsEntry: string | null
    resultItemEntry: string | null
  } | null
  icon: {
    path: string
  } | null
}

/** 插件详情：插件级基础视图（与 plugin_list 同构，后端 flatten 展开）+ 详情专属字段。 */
export type PluginDetail = PluginInfo & {
  supportedOs: string[]
  manifest: PluginManifest | null
}

export function pluginGetDetail(pluginId: string): Promise<PluginDetail> {
  return invokeCommand<PluginDetail>('plugin_get_detail', { pluginId })
}

export function pluginReload(pluginId: string): Promise<void> {
  return invokeCommand<void>('plugin_reload', { pluginId })
}

export function pluginUninstall(pluginId: string): Promise<void> {
  return invokeCommand<void>('plugin_uninstall', { pluginId })
}

export function pluginInstallLocal(filePath: string, overwrite = false): Promise<PluginInfo> {
  return invokeCommand<PluginInfo>('plugin_install_local', { filePath, overwrite })
}

/** 读取待安装插件包（.zip 或插件目录）的 manifest，供安装确认页预检展示；不执行安装。 */
export function pluginInspectPackage(filePath: string): Promise<PluginManifest> {
  return invokeCommand<PluginManifest>('plugin_inspect_package', { filePath })
}

export function pluginSetEnabled(pluginId: string, enabled: boolean): Promise<void> {
  return invokeCommand<void>('plugin_set_enabled', { pluginId, enabled })
}

export function pluginGetLogs(pluginId: string, tailLines?: number): Promise<string[]> {
  return invokeCommand<string[]>('plugin_get_logs', { pluginId, tailLines })
}

// ---- 插件市场 ----

/** 插件市场条目（GitHub topic: zerolaunch-plugin 搜索结果，已排除主程序仓库）。 */
export interface MarketRepo {
  fullName: string
  name: string
  description: string
  htmlUrl: string
}

/** 仓库最新发布的卡片元数据（tag + 清单 + 图标/兜底头像）。
 *
 * 由后端走 `github.com` 的 release 网页路由与 CDN 获取，不消耗 GitHub REST API 额度；
 * manifest/icon 来自发布 CI 随 zip 一并上传的 release 附件（`manifest.toml` 与
 * 清单 `[icon].path` 同名图标文件），使卡片无需下载整包即可展示插件身份。
 * tagName 为 null 表示该仓库没有任何发布版本（安装按钮置灰）；manifest 为 null
 * 且 metadataError 为 null 表示旧版本发布未附带元数据（安装照常可用，icon 退回
 * ownerAvatar）；metadataError 非 null 表示附件存在但不可用（如清单与该宿主不兼容）。
 * 安装用的附件下载地址不下发前端（安装由后端完成）。 */
export interface MarketCardMeta {
  tagName: string | null
  manifest: PluginManifest | null
  metadataError: string | null
  icon: string | null
  ownerAvatar: string | null
}

/** 市场安装预检响应：最新发布信息 + 包内 manifest（供安装确认弹窗展示）。
 *
 * 预检时下载的整包会暂存在后端缓存里，marketInstall 命中同一附件即直接复用、
 * 不再二次下载；确认弹窗关闭时由 marketDiscardPreview 释放该暂存。 */
export interface MarketPackagePreview {
  tagName: string
  assetName: string
  manifest: PluginManifest
}

/** 市场列表响应 —— 仓库列表 + 数据年龄 + 本次刷新失败原因（与 Rust MarketListResult 一一对应）。
 * 后端列表走 24h 磁盘缓存，故 fetchedAt 是数据真实抓取时刻；staleReason 非 null 表示
 * 本次实时刷新失败（限流/断网）、当前展示的是缓存数据。 */
export interface MarketListResult {
  repos: MarketRepo[]
  fetchedAt: number
  staleReason: string | null
}

/** 拉取插件市场仓库列表；force = true 为手动刷新（绕过 24h 缓存时限）。 */
export function marketList(force = false): Promise<MarketListResult> {
  return invokeCommand<MarketListResult>('market_list', { force })
}

/** 查询仓库最新发布的卡片元数据（不下载整包，也不占用 GitHub REST API 额度）；
 * force = true 为手动刷新（绕过 24h 缓存时限）。 */
export function marketGetMeta(fullName: string, force = false): Promise<MarketCardMeta> {
  return invokeCommand<MarketCardMeta>('market_get_meta', { fullName, force })
}

/** 安装仓库最新发布中的插件包（解析 → 下载 → 安装一步完成）。 */
export function marketInstall(fullName: string, overwrite = false): Promise<PluginInfo> {
  return invokeCommand<PluginInfo>('market_install', { fullName, overwrite })
}

/** 预检仓库最新发布插件包：下载并解析其 manifest，供安装确认弹窗展示；暂存供安装复用。 */
export function marketPreviewPackage(fullName: string): Promise<MarketPackagePreview> {
  return invokeCommand<MarketPackagePreview>('market_preview_package', { fullName })
}

/** 释放市场预检暂存的插件包（安装确认弹窗取消/关闭时调用；幂等）。 */
export function marketDiscardPreview(assetName: string): Promise<void> {
  return invokeCommand<void>('market_discard_preview', { assetName })
}

export interface CliInfo {
  host: string
  port: number
  token: string
}

export function cliGetInfo(): Promise<CliInfo> {
  return invokeCommand<CliInfo>('cli_get_info')
}

// ---- Debug Tools ----

export function debugTestSearchTime(query: string): Promise<SearchTimingResult> {
  return invokeCommand('debug_test_search_time', { query })
}

export function debugTestIndexTime(): Promise<IndexTimingResult> {
  return invokeCommand('debug_test_index_time')
}

export function debugGetSearchKeys(name: string): Promise<string[]> {
  return invokeCommand('debug_get_search_keys', { name })
}

export function debugSearchDetail(query: string): Promise<SearchDetailItem[]> {
  return invokeCommand('debug_search_detail', { query })
}
export function debugCopySearchDetail(text: string): Promise<void> {
  return invokeCommand('debug_copy_search_detail', { text })
}

/** AI 助手调试轨迹：最近若干次提问的上下文与工具调用记录（最新在前）。 */
export function debugGetAgentTraces(): Promise<AgentTrace[]> {
  return invokeCommand('debug_get_agent_traces')
}

// ---- i18n ----

/**
 * 获取指定语言下所有已加载第三方插件的翻译目录（嵌套结构，命名空间 `plugin.<id>.`）。
 * @param lang 语言码（zh-Hans / zh-Hant / en）
 */
export function i18nGetPluginTranslations(lang: string): Promise<PluginTranslationCatalog> {
  return invokeCommand<PluginTranslationCatalog>('i18n_get_plugin_translations', { lang })
}

// ---- 系统集成 ----

/**
 * 将文本写入系统剪贴板。
 * 剪贴板属平台能力，必须经宿主写入（前端不直接调用平台 API）；调用失败时 reject。
 */
export function copyToClipboard(text: string): Promise<void> {
  return invokeCommand<void>('copy_to_clipboard', { text })
}

/** 拖入路径的类型判定结果（`path_kind` 返回项）。 */
export interface PathKindInfo {
  path: string
  kind: 'file' | 'directory' | 'unavailable'
}

/**
 * 批量判定路径是文件还是目录。
 * 设置页拖放只拿到路径字符串，前端不访问文件系统，类型判定须经宿主；返回顺序与入参一致。
 */
export function pathKind(paths: string[]): Promise<PathKindInfo[]> {
  return invokeCommand<PathKindInfo[]>('path_kind', { paths })
}

/**
 * 用系统默认浏览器打开外链。
 * webview 内 `target=_blank` 只会打开空白窗口，须走 shell 插件；调用失败时 reject。
 */
export function openExternal(url: string): Promise<void> {
  return shellOpen(url)
}

// ---- AI 助手 ----

/**
 * 检索设置字段（宿主侧确定性匹配，不调用模型）。
 * @param query 关键词
 */
export function helpSearch(query: string): Promise<HelpHit[]> {
  return invokeCommand<HelpHit[]>('help_search', { query })
}

/**
 * 向 AI 助手提问；未配置模型、模型不在清单或模型调用失败时 reject。
 * @param question 用户问题
 * @param navigation 组件的设置页点击路径（宿主写入说明书，用于给出逐步导航）
 * @param history 本次提问之前的对话（宿主据此接续多轮澄清）
 */
export function helpAsk(
  question: string,
  navigation: HelpNavigation[],
  history: HelpMessage[],
): Promise<HelpAnswer> {
  return invokeCommand<HelpAnswer>('help_ask', { payload: { question, navigation, history } })
}

// ---- 版本更新 ----

/** 最近一次更新检查的结果（`update_check` / `update_get_status` 返回体）。 */
export interface UpdateStatus {
  /** 当前运行版本（不含 `v` 前缀）。 */
  currentVersion: string
  /** 最新发布版本（不含 `v` 前缀）；`null` 表示尚未成功检查或仓库无发布。 */
  latestVersion: string | null
  /** 最新版本是否高于当前版本。 */
  hasUpdate: boolean
  /** 最新版本的发布页地址；`null` 表示没有可跳转的目标。 */
  releaseUrl: string | null
  /** 最近一次检查完成时间（本地时间）；`null` 表示从未检查。 */
  checkedAt: string | null
  /** 最近一次检查的失败原因；成功后为 `null`。 */
  error: string | null
}

/**
 * 主动检查新版本。
 * 网络失败不 reject，原因写在返回值的 `error`；不自动打开浏览器。
 */
export function checkUpdate(): Promise<UpdateStatus> {
  return invokeCommand<UpdateStatus>('update_check')
}

/** 读取最近一次检查结果（不发起网络请求）。 */
export function getUpdateStatus(): Promise<UpdateStatus> {
  return invokeCommand<UpdateStatus>('update_get_status')
}

/** 单个版本的结构化更新内容（`update_get_notes` 返回体的一部分，编译期内嵌）。 */
export interface VersionNotes {
  /** 版本号（不含 `v` 前缀）。 */
  version: string
  /** 发布日期（`YYYY-MM-DD`）；历史条目缺失时为空串。 */
  releasedAt: string
  /** AI 摘要正文（Markdown 子集：段落、无序列表、引用、行内加粗与代码）。 */
  summary: string
  /** 按类型分类的变更条目；无分类时为空数组。 */
  sections: { title: string; items: string[] }[]
  /** 与上一版本的 compare 链接；缺失时为空串。 */
  compareUrl: string
}

/** `update_get_notes` 返回体：当前版本、上次运行版本与二者之间的条目。 */
export interface UpdateNotes {
  /** 当前运行版本（不含 `v` 前缀）。 */
  currentVersion: string
  /** 上次运行版本；`null` 表示首次运行或记录无法解析（此时不展示更新页）。 */
  lastVersion: string | null
  /** `(lastVersion, currentVersion]` 区间内的条目，按版本升序。 */
  versions: VersionNotes[]
}

/** 读取构建期内嵌的本次更新内容（无网络请求）。 */
export function getUpdateNotes(): Promise<UpdateNotes> {
  return invokeCommand<UpdateNotes>('update_get_notes')
}

// ---- 图标总览页 ----

/** 图标总览页单条数据。 */
export interface IconGalleryEntry {
  /** 候选项 id。 */
  id: number
  /** 候选项展示名称。 */
  name: string
  /** 图标来源：网址、文件路径或扩展名。 */
  source: string
  /** 图标 data URL；空串表示尚未取得，后台补齐后经 `bridge-icon-updated` 回填。 */
  icon: string
}

/** 图标总览页列表（含候选缓存世代，用于过滤后台回填事件）。 */
export interface IconGalleryList {
  generation: number
  entries: IconGalleryEntry[]
}

/** 列出候选缓存中的全部图标；未缓存条目由后台补齐并推送更新事件。 */
export function iconGalleryList(): Promise<IconGalleryList> {
  return invokeCommand<IconGalleryList>('icon_gallery_list')
}

/** 整体重试：清空失败记录并重新排队补齐未缓存的图标。 */
export function iconGalleryRetryAll(): Promise<IconGalleryList> {
  return invokeCommand<IconGalleryList>('icon_gallery_retry_all')
}

// ---- 搜索准确率统计 ----

/** 读取搜索准确率统计快照（准确率由调用方按 success / total 计算）。 */
export function statsGetSearchAccuracy(): Promise<SearchAccuracySnapshot> {
  return invokeCommand<SearchAccuracySnapshot>('stats_get_search_accuracy')
}

/** 选择搜索准确率统计的导出路径；用户取消时为 null。 */
export function pickStatsExportPath(filterLabel: string): Promise<string | null> {
  return save({
    defaultPath: 'search_accuracy.json',
    filters: [{ name: filterLabel, extensions: ['json'] }],
  })
}

/** 将当前搜索准确率统计导出为 JSON 文件。 */
export function statsExportSearchAccuracy(destPath: string): Promise<void> {
  return invokeCommand<void>('stats_export_search_accuracy', { destPath })
}
