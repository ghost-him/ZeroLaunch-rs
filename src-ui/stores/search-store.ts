import { defineStore } from 'pinia'
import { ref, computed, watch } from 'vue'
import {
  bridgeQuery, bridgeConfirm, bridgePinCandidate, bridgeExecutePinned, bridgeUnpinPinned, bridgeMovePinned,
  bridgeRefreshCandidates, bridgeExcludeOptions, bridgeExcludeCandidate,
  bridgeHideWindow, configGetSettings, configApplySettings, getUpdateNotes, type UpdateNotes,
} from '../bridge/commands'
import type { IconUpdatedPayload, ListItem, ResultAction, BridgeQueryResponse, ConfirmResponse, PanelInteraction, SessionStateEvent, ExcludeOptions, ExclusionKind } from '../bridge/contract'
import { onCandidatesReady, onIconUpdated, onSessionState } from '../bridge/events'
import { i18n } from '../i18n'

/**
 * 会话模式 —— 与后端响应 `BridgeQueryResponse.mode` 同词表（snake_case）。
 * 注意：与事件 `session-state.view`（camelCase，见 contract.ts HostView/PluginView）
 * 是不同值空间，勿混用；两者 'none'/'search' 拼写恰好相同。
 * 插件面板形态直接透传响应 mode：'plugin_panel'（行内）/ 'plugin_immersive'（全页面）。
 */
export type SessionMode =
  | 'none'
  | 'search'
  | 'inline_param'
  | 'param_panel'
  | 'plugin_panel'
  | 'plugin_immersive'

export interface InlineParamState {
  candidateId: number
  candidateGeneration: number
  triggerKeyword: string
  paramInput: string
  userArgCount: number
}

export interface ParamField {
  index: number
  label: string
  value: string
}

export interface ParamPanelState {
  candidateId: number
  candidateGeneration: number
  candidateItem: ListItem
  fields: ParamField[]
  focusedFieldIndex: number
  /** 进入参数面板时列表首位候选项 ID（执行时回传后端做准确率统计）。 */
  firstCandidateId: number
  /** 最近一次 Enter 提交因存在未填字段被拒；字段编辑时清除。 */
  invalid: boolean
}

/** 隐藏方式选择面板状态 —— 窗口内的前端本地模态态（无对应后端会话形态）。 */
export interface ExcludeChooserState {
  /** 目标候选项（面板头部展示用）。 */
  item: ListItem
  /** 目标候选项 ID（提交后端定位缓存候选项）。 */
  candidateId: number
  /** 后端推导的三类取值（前端不自行推导路径/目录）。 */
  options: ExcludeOptions
  /** 当前选中的隐藏方式。 */
  kind: ExclusionKind
  /** 关键字包含的取值（仅 kind === 'contains' 时提交）。 */
  keyword: string
}

/** 该候选项可选的隐藏方式：后端未给出目录目标（folder 为 null）时不提供目录方式。 */
export function availableExcludeKinds(options: ExcludeOptions): ExclusionKind[] {
  return options.folder === null ? ['exact', 'contains'] : ['exact', 'path_prefix', 'contains']
}

export const useSearchStore = defineStore('search', () => {
  // ---- 状态 ----
  const query = ref('')
  const results = ref<ListItem[]>([])
  const selectedIndex = ref(0)
  const selectedActionIndex = ref(0)
  // 选中项切换时重置动作选择：不同候选项的动作集合互不相同，残留的旧索引
  // 会让仅支持少量动作的候选项显示为「未选择任何动作」（Footer 高亮无匹配）。
  // flush: 'sync' 保证点击选中后 doConfirm 读取到的已是重置值。
  watch(selectedIndex, () => {
    selectedActionIndex.value = 0
  }, { flush: 'sync' })
  const sessionMode = ref<SessionMode>('none')

  /** 常驻结果框开关：空查询时显示按历史启动排序的常用候选项。
   *  缓存 window-behavior-config.is_show_home_on_empty_query，配置变更事件时刷新。 */
  const homeEnabled = ref(false)

  // 插件面板
  const panelType = ref<string | null>(null)
  const panelData = ref<unknown>(null)
  const panelActions = ref<ResultAction[]>([])
  /** 当前插件面板的通用交互策略。 */
  const panelInteraction = ref<PanelInteraction | null>(null)
  /** 当前插件面板所属插件 ID（来自 session-state 事件；宿主面板为 null）。供键盘解释器转发面板按键动作。 */
  const currentPluginId = ref<string | null>(null)
  /** 插件元数据缓存（pluginId → 显示名/图标/形态）：由 useKeyboardRouter 在插件列表刷新时填充，
   *  供 Footer/搜索栏前缀渲染当前插件标识。 */
  const pluginMeta = ref<Record<string, { name: string; icon: string | null; mode: 'inline' | 'panel' }>>({})
  /** 会话代际：随 bridge_query / bridge_confirm 响应单调递增更新，确认请求回传校验。 */
  const currentGeneration = ref(0)
  /** 候选缓存世代：查询响应下发，确认时回传后端校验（防止缓存刷新后 id 漂移）。 */
  const currentCandidateGeneration = ref(0)
  /** 后台可能在 IPC 返回前就发布新候选，已显示结果的世代不能随通知提前改变。 */
  const publishedGeneration = ref(0)
  /** 空结果是否因启动预热未完成：后端缓存世代为 0 表示首轮候选项采集尚未完成，
   *  此时空搜索的真实语义是「正在初始化」，而非「无结果」。由 bridge_query 响应下发。 */
  const initializing = ref(false)
  /** 防抖定时器 */
  let debounceTimer: number | null = null

  /// 取消挂起中的防抖查询。输入清空、退出面板、隐藏窗口等「放弃输入」的路径必须调用，
  /// 否则定时器到期仍会发出 IPC，造成后端真实执行查询（如消耗 LLM 配额的幽灵翻译）。
  function cancelPendingDebounce() {
    if (debounceTimer !== null) {
      clearTimeout(debounceTimer)
      debounceTimer = null
    }
  }

  // 行内参数模式
  const inlineParamState = ref<InlineParamState | null>(null)

  // 参数面板模式
  const paramPanelState = ref<ParamPanelState | null>(null)
  const parameterExpired = computed(() => {
    const target = inlineParamState.value ?? paramPanelState.value
    return !!target && target.candidateGeneration < publishedGeneration.value
  })

  /** 隐藏方式选择面板（右键「不再显示」）：非空即面板打开并独占键盘。 */
  const excludeChooser = ref<ExcludeChooserState | null>(null)

  /** 递增序号，丢弃过期的 bridge_query 响应，避免慢请求盖写新输入。 */
  let querySeq = 0
  // 后台图标可能早于查询响应到达，只为当前在途请求暂存。
  let pendingQuery: { icons: IconUpdatedPayload[] } | null = null

  /** 确认查询在途标志：在途时忽略重复 Enter（不发查询=不加序号）。 */
  const confirmInFlight = ref(false)
  /** 面板查询在途标志：查询已发出且仍属于当前插件面板（未退出），响应到达后清除。供插件面板感知「查询处理中」。 */
  const panelQueryInFlight = ref(false)

  // ---- 派生 ----
  const isIdle = computed(() => query.value === '')

  /// 主页（空查询常驻结果框）激活：开关开启时空查询发真实 IPC 加载主页候选项，
  /// 后端返回搜索形态（sessionMode='search'）且查询文本保持为空。
  /// 与 isIdle 并存：isIdle 保持 query==='' 语义（inline_param 等模式沿用），
  /// 主页渲染在此处额外豁免 isIdle 的抑制。
  const isHomeActive = computed(
    () => homeEnabled.value && sessionMode.value === 'search' && query.value === '',
  )

  const selectedItem = computed(() => {
    if (selectedIndex.value < 0 || results.value.length === 0) return null
    const idx = Math.min(selectedIndex.value, results.value.length - 1)
    return results.value[idx]
  })

  // ---- 转义序列解析 ----

  /**
   * 解析行内参数输入，支持转义：
   * - 未转义空格 = 参数分隔符
   * - \空格 = 字面空格
   * - \\ = 字面反斜杠
   */
  function parseInlineArgs(input: string): string[] {
    const args: string[] = []
    let current = ''
    let i = 0

    while (i < input.length) {
      if (input[i] === '\\' && i + 1 < input.length) {
        if (input[i + 1] === ' ') {
          current += ' '
          i += 2
        } else if (input[i + 1] === '\\') {
          current += '\\'
          i += 2
        } else {
          current += input[i]
          i++
        }
      } else if (input[i] === ' ') {
        if (current.length > 0) {
          args.push(current)
          current = ''
        }
        i++
      } else {
        current += input[i]
        i++
      }
    }
    if (current.length > 0) {
      args.push(current)
    }
    return args
  }

  // ---- 动作 ----

  /// 当前行内插件面板的触发词列表（来自 session-state 事件 inputMatch）。
  /// 用于退出判定：输入不再匹配任何触发词（无空格或首词不在集合中）时立即查询退出，
  /// 退出操作独立于插件防抖配置（如从 "fy hello" 回退到 "fy" 不受防抖延迟）。
  let panelTriggerKeywords: string[] = []

  /// 当前插件面板的触发模型（来自 session-state 事件 inputMatch 的镜像）。
  /// 'keywords' = 触发词镜像可本地判定；'custom' = 由插件 match_query 自决，前端无本地谓词；
  /// null = 宿主面板/无插件会话。
  let panelMatchModel: 'keywords' | 'custom' | null = null

  /// 查询文本是否仍属于当前插件面板。
  /// 输入交互层判定（RULES.md 前后端职责边界）：仅用于 IPC 前时序决策（防抖豁免、在途提示），
  /// 权威路由仍由后端 UI 查询入口（SessionDispatcher::route_query_ui）裁决；判定参数（触发模型/触发词）来自后端 session-state 事件，
  /// 镜像变更须与后端同步（frontend-input-interaction 规则）。
  /// - custom 模型：无本地谓词，权威路由在后端（插件 match_query），任一非空输入都视为仍属本面板（粘性），
  ///   退出由后端推送归属变更（宿主会话事件 kind 'host'，currentPluginId 清空）驱动；
  /// - keywords 模型：镜像后端 SessionDispatcher::locate_plugin 的关键词判定（keyword_trigger_match）：
  ///   含空格且首词大小写不敏感命中触发词。
  function queryStillInPanel(raw: string): boolean {
    if (panelMatchModel === 'custom') return raw.trim().length > 0
    if (panelTriggerKeywords.length === 0) return false
    const firstWord = raw.split(' ')[0].toLowerCase()
    return raw.includes(' ') && panelTriggerKeywords.some((kw) => kw.toLowerCase() === firstWord)
  }

  /// 清理所有会话展示状态（结果/面板/参数/选中索引/在途标志）。
  /// 会话「清空输入」与「本地复位」共用；不处理 query 文本与防抖/序号（调用方负责）。
  function clearSessionState() {
    results.value = []
    pendingQuery = null
    excludeChooser.value = null
    sessionMode.value = 'none'
    initializing.value = false
    panelType.value = null
    panelData.value = null
    panelActions.value = []
    panelInteraction.value = null
    panelTriggerKeywords = []
    panelMatchModel = null
    currentPluginId.value = null
    confirmInFlight.value = false
    inlineParamState.value = null
    paramPanelState.value = null
    selectedIndex.value = 0
    selectedActionIndex.value = 0
    panelQueryInFlight.value = false
  }

  /// 读取常驻结果框开关（window-behavior-config.is_show_home_on_empty_query）。
  /// 失败按关闭处理（不影响搜索主流程）。配置变更事件（onConfigChanged）时由视图层调用刷新。
  async function fetchHomeSetting() {
    try {
      const s = (await configGetSettings('window-behavior-config')) as Record<string, unknown> | null
      homeEnabled.value = s?.is_show_home_on_empty_query === true
    } catch (e) {
      console.warn('[search-store] 读取常驻结果框设置失败:', e)
      homeEnabled.value = false
    }
  }

  // ---- 快速设置页（首次启动引导） ----

  /** 快速设置页是否显示：窗口内前端本地页面，无对应后端会话形态（同 excludeChooser）。 */
  const quickSetupVisible = ref(false)

  /** 宿主键盘请求完成快速设置的计数器：页面监听后复用按钮的完成逻辑。 */
  const quickSetupFinishRequest = ref(0)

  /** 配置写入链：整组件覆盖式提交必须串行，避免并发读-改-写互相覆盖。 */
  let configWriteChain: Promise<void> = Promise.resolve()

  /// 在写链上排队执行一次配置写入：失败不阻断后续任务（错误仍抛给调用方）。
  function enqueueConfigWrite<T>(task: () => Promise<T>): Promise<T> {
    const run = configWriteChain.then(task)
    configWriteChain = run.then(() => undefined, () => undefined)
    return run
  }

  /// 读取引导标记：未完成时打开快速设置页（窗口由后端在首次启动时唤出）。
  /// 读取失败按已完成处理，避免异常情况下每次唤出都被引导页挡住。
  async function initQuickSetup() {
    try {
      const general = (await configGetSettings('general-config')) as Record<string, unknown> | null
      quickSetupVisible.value = general?.is_quick_setup_done !== true
    } catch (e) {
      console.warn('[search-store] 读取快速设置标记失败:', e)
      quickSetupVisible.value = false
    }
  }

  /// 写入一个快速设置字段：整组件覆盖式提交，必须先读后合并，
  /// 缺字段会让该组件其余配置落回默认值。
  /// 参数：componentId - 组件 id；key - 字段键；value - 新值。
  /// 返回：本次写入完成的 Promise（失败抛出，由调用方回滚展示值）。
  function writeQuickSetupField(componentId: string, key: string, value: unknown): Promise<void> {
    return enqueueConfigWrite(async () => {
      const current = (await configGetSettings(componentId)) as Record<string, unknown> | null
      await configApplySettings(componentId, { ...(current ?? {}), [key]: value })
    })
  }

  /** 请求快速设置页执行「开始使用」：键盘绑定只发请求，页面复用现有写入与错误处理。 */
  function requestQuickSetupFinish(): void {
    quickSetupFinishRequest.value++
  }

  /// 完成快速设置：把页面当前值合并写入各组件（重试此前失败的写入），
  /// 成功后置引导标记并关闭页面；任一步失败抛出，页面保持打开供重试。
  /// 参数：values - componentId → 该组件要写入的字段值。
  async function completeQuickSetup(values: Record<string, Record<string, unknown>>): Promise<void> {
    await configWriteChain
    let generalMerged: Record<string, unknown> | null = null
    for (const [componentId, patch] of Object.entries(values)) {
      const current = (await configGetSettings(componentId)) as Record<string, unknown> | null
      const merged = { ...(current ?? {}), ...patch }
      if (componentId === 'general-config') {
        generalMerged = merged
        continue
      }
      await configApplySettings(componentId, merged)
    }
    // 引导标记与页面字段并入同一次 general-config 提交：少一次整组件覆盖与副作用回调。
    const general =
      generalMerged ??
      ((await configGetSettings('general-config')) as Record<string, unknown> | null) ??
      {}
    await configApplySettings('general-config', { ...general, is_quick_setup_done: true })
    quickSetupVisible.value = false
  }

  // ---- 本次更新页（升级后引导） ----

  /** 更新内容页是否显示：整页独占，与快速设置页互斥（快速设置优先）。 */
  const updateNotesVisible = ref(false)

  /** 待展示的更新内容；`null` 表示未加载或无内容。 */
  const updateNotes = ref<UpdateNotes | null>(null)

  /// 合并写入 general-config 的若干字段：在写链上读最新值后合并，避免覆盖其它字段。
  function queueGeneralPatch(patch: Record<string, unknown>): Promise<void> {
    return enqueueConfigWrite(async () => {
      const current = (await configGetSettings('general-config')) as Record<string, unknown> | null
      await configApplySettings('general-config', { ...(current ?? {}), ...patch })
    })
  }

  /// 读取本次更新内容：首次运行只记录当前版本不弹页；升级后展示区间条目。
  /// 快速设置页显示期间不抢占页面，直接记录版本（下次升级再看更新内容）。
  /// 用户在通用设置中关闭「升级后显示更新说明」时同样只记录版本。
  async function initUpdateNotes() {
    try {
      const notes = await getUpdateNotes()
      const general = (await configGetSettings('general-config')) as Record<string, unknown> | null
      const enabled = general?.show_update_notes !== false
      const changed = notes.lastVersion !== notes.currentVersion
      const shouldShow =
        enabled &&
        changed &&
        notes.lastVersion !== null &&
        notes.versions.length > 0 &&
        !quickSetupVisible.value
      if (!shouldShow) {
        // 首次运行 / 用户关闭展示 / 无可展示内容 / 快速设置优先：直接落当前版本，避免每次启动重复判断。
        if (changed) await queueGeneralPatch({ last_run_version: notes.currentVersion })
        return
      }
      updateNotes.value = notes
      updateNotesVisible.value = true
    } catch (e) {
      console.warn('[search-store] 读取更新内容失败:', e)
    }
  }

  /// 关闭更新页并记录已读版本；写入失败下次启动会再次展示（可接受）。
  async function dismissUpdateNotes() {
    updateNotesVisible.value = false
    const current = updateNotes.value?.currentVersion
    updateNotes.value = null
    if (!current) return
    try {
      await queueGeneralPatch({ last_run_version: current })
    } catch (e) {
      console.warn('[search-store] 记录已读版本失败:', e)
    }
  }

  async function doQuery(raw: string, confirm = false) {
    query.value = raw
    const seq = ++querySeq

    // 任何新查询（含清空/退出）都取代挂起的防抖定时器
    cancelPendingDebounce()

    if (raw === '') {
      // 空查询语义由后端裁决（权威）：常驻结果框开启 → 加载主页候选（展示状态保留至响应
      // 到达后原子替换，避免「清空 → 空态 → 主页」闪烁）；关闭 → 后端结束会话并推送会话
      // 结束投影（前端据此复位本地状态，无需在此自行拆除会话）。
      doQueryImpl(raw, seq, confirm)
      return
    }

    // 非确认查询（输入/路由变化）：解除确认在途状态（文本已变化，之后 Enter 可重新确认）。
    if (!confirm) {
      confirmInFlight.value = false
    }

    // 退出判定（优先于防抖）：行内插件面板内，输入不再匹配当前插件触发词
    // （无空格或首词不在触发词集合）→ 立即查询退出，不受插件防抖延迟。
    // 判定结果仍由后端路由裁决，正确性无损。
    const shouldExit = panelTriggerKeywords.length > 0 && !queryStillInPanel(raw)
    // 防抖：未达间隔前不发送 IPC（首次或 dm=0 时直发；onEnter 手动模式忽略防抖）
    const dm = shouldExit
      ? 0
      : (panelInteraction.value?.queryTrigger === 'onEnter'
        ? 0
        : (panelInteraction.value?.queryDebounceMs ?? 0))
    if (dm > 0) {
      debounceTimer = window.setTimeout(() => {
        debounceTimer = null
        // 兜底：期间已有新查询（seq 已递增）则不再发 IPC
        if (seq !== querySeq) return
        doQueryImpl(raw, seq, confirm)
      }, dm)
      return
    }

    doQueryImpl(raw, seq, confirm)
  }

  /** 仅在后台重查时恢复原目标和动作。目标消失就取消选中，避免回车误执行新首项。 */
  function applyResults(items: ListItem[], refresh: boolean) {
    const previous = refresh ? selectedItem.value : null
    const action = previous?.actions[selectedActionIndex.value]?.id
    let index = refresh && selectedIndex.value < 0 ? -1 : 0
    if (previous) {
      index = items.findIndex(item => item.targetType === previous.targetType
        && item.title === previous.title && item.subtitle === previous.subtitle)
    }
    const nextAction = action && index >= 0 ? items[index].actions.findIndex(a => a.id === action) : 0
    results.value = items
    selectedIndex.value = nextAction < 0 ? -1 : index
    selectedActionIndex.value = Math.max(nextAction, 0)
  }

  async function doQueryImpl(raw: string, seq: number, confirm: boolean, refresh = false): Promise<void> {
    // 面板查询在途（通用状态）：查询仍属于当前插件面板时置位，响应到达后清除。
    // 供插件面板感知「查询处理中」（如翻译面板据此提示「已开始翻译」）。
    panelQueryInFlight.value = queryStillInPanel(raw)
    const startedAt = publishedGeneration.value
    const request = { icons: [] as IconUpdatedPayload[] }
    pendingQuery = request
    try {
      // 查询日志由后端 tracing 记录（含脱敏预览），前端不再打印原始输入
      const resp: BridgeQueryResponse = await bridgeQuery(raw, confirm)

      if (seq !== querySeq) return

      // 确认查询响应已到达（无论结果如何），解除在途标志，允许下一次确认。
      confirmInFlight.value = false

      // 结果、会话与候选世代必须整包接收，不能把旧 ID 配上新世代。
      if (resp.generation < currentGeneration.value || resp.candidateGeneration < currentCandidateGeneration.value) return
      if ((resp.mode === 'search' || resp.mode === 'inline_param') && resp.candidateGeneration < publishedGeneration.value) {
        // 刷新在查询途中完成，只重放被这次刷新赶上的普通查询。
        if (!confirm && startedAt < publishedGeneration.value) await doQueryImpl(raw, seq, false, refresh)
        return
      }
      currentGeneration.value = resp.generation
      currentCandidateGeneration.value = resp.candidateGeneration
      excludeChooser.value = null
      if (resp.mode !== 'search') selectedActionIndex.value = 0

      // 启动预热未完成时候选缓存世代保持 0（首轮采集完成后才自增）：
      // 空搜索据此改示「正在初始化」而非「无结果」。
      initializing.value =
        resp.mode === 'search' && resp.results.length === 0 && resp.candidateGeneration === 0

      switch (resp.mode) {
        case 'search':
          applyResults(resp.results, refresh)
          request.icons.forEach(patchIcon)
          panelInteraction.value = null
          panelTriggerKeywords = []
          panelMatchModel = null
          currentPluginId.value = null
          sessionMode.value = 'search'
          break
        case 'inline_param':
          results.value = []
          panelInteraction.value = null
          panelTriggerKeywords = []
          panelMatchModel = null
          sessionMode.value = 'inline_param'
          inlineParamState.value = {
            candidateId: resp.inlineParam.candidateId,
            candidateGeneration: resp.candidateGeneration,
            triggerKeyword: resp.inlineParam.triggerKeyword,
            paramInput: '',
            userArgCount: resp.inlineParam.userArgCount,
          }
          query.value = ''
          break
        case 'plugin_panel':
        case 'plugin_immersive':
          results.value = []
          // 直接透传响应 mode（与 store SessionMode 词表一致，snake_case）
          sessionMode.value = resp.mode
          panelType.value = resp.panelType
          panelData.value = resp.panelData
          panelActions.value = resp.panelActions
          selectedIndex.value = 0
          break
      }
    } catch (e) {
      if (seq !== querySeq) return
      // 查询失败同样解除在途标志，避免后续 Enter 被永久拦截。
      confirmInFlight.value = false
      console.error('[doQuery] Query failed:', e)
    } finally {
      if (pendingQuery === request) pendingQuery = null
      // 仅当前查询可清除在途标志：过期响应不得覆盖新查询的在途状态。
      if (seq === querySeq) {
        panelQueryInFlight.value = false
      }
    }
  }

  async function doConfirm(index?: number, actionId?: string) {
    // 插件模式（行内或全页面）
    if (sessionMode.value === 'plugin_panel' || sessionMode.value === 'plugin_immersive') {
      let targetActionId = actionId
      if (!targetActionId) {
        const action = panelActions.value[selectedActionIndex.value]
        targetActionId = action?.id ?? panelActions.value.find((a) => a.isDefault)?.id
      }
      if (!targetActionId) return

      // 先隐藏窗口再执行（launcher 瞬时工具语义）：成功路径窗口已消失；
      // 失败路径由后端弹系统通知兜底，此处仅记录日志。
      // 载荷先捕获：resetSessionAndHide 会清空 query 与会话状态。
      const payload = {
        kind: 'candidate' as const,
        candidateId: 0,
        actionId: targetActionId,
        queryText: query.value,
        generation: currentGeneration.value,
        candidateGeneration: currentCandidateGeneration.value,
      }
      resetSessionAndHide()
      try {
        await bridgeConfirm(payload)
      } catch (e) {
        console.error('[doConfirm] Plugin action failed:', e)
      }
      return
    }

    // Search mode
    if (currentCandidateGeneration.value < publishedGeneration.value) return
    const idx = index ?? selectedIndex.value
    const item = results.value[idx]
    if (!item) return

    let targetActionId = actionId
    if (!targetActionId) {
      const actionIdx = Math.min(selectedActionIndex.value, item.actions.length - 1)
      const action = item.actions[actionIdx]
      targetActionId = action?.id ?? item.actions.find((a) => a.isDefault)?.id
    }
    if (!targetActionId) return

    // 插件候选（沉浸式插件唤醒项，targetType === 'Plugin'）：直接确认，不先隐藏
    // 窗口；后端 wake_plugin 统一保证窗口可见（幂等），由唤醒推送的会话事件接管渲染。
    if (item.targetType === 'Plugin') {
      try {
        await bridgeConfirm({
          kind: 'candidate',
          candidateId: item.id,
          actionId: targetActionId,
          queryText: query.value,
          generation: currentGeneration.value,
          candidateGeneration: currentCandidateGeneration.value,
        })
      } catch (e) {
        console.error('[doConfirm] Plugin wake failed:', e)
      }
      return
    }

    // 列表首位候选项 ID：用于后端准确率统计（与当前选中项相等即首位命中）。
    const firstCandidateId = results.value[0]?.id ?? item.id

    // 参数候选（userArgCount > 0，本次确认未带参数）→ 后端必返回 enterParamPanel
    // （镜像 route_confirm：user_arg_count > 0 且 user_args 为空 → 进参数面板）：
    // 窗口保持可见等待参数输入，不适用先隐藏后执行。判定参数取自后端下发的候选数据。
    if (item.userArgCount > 0) {
      const seq = querySeq
      let resp: ConfirmResponse
      try {
        resp = await bridgeConfirm({
          kind: 'candidate',
          candidateId: item.id,
          actionId: targetActionId,
          queryText: query.value,
          generation: currentGeneration.value,
          candidateGeneration: currentCandidateGeneration.value,
          firstCandidateId,
        })
      } catch (e) {
        console.error('[doConfirm] Search action failed:', e)
        return
      }

      // 确认在途时，查询、列表或会话都可能已被替换。
      if (seq !== querySeq || results.value[idx] !== item) return
      if (resp.status === 'enterParamPanel') {
        if (resp.generation < currentGeneration.value || resp.candidateGeneration !== currentCandidateGeneration.value) return
        currentGeneration.value = resp.generation
        const fields: ParamField[] = Array.from({ length: resp.userArgCount }, (_, i) => ({
          index: i,
          label: i18n.global.t('search.paramLabel', { n: i + 1 }),
          value: '',
        }))
        sessionMode.value = 'param_panel'
        paramPanelState.value = {
          candidateId: resp.candidateId,
          candidateGeneration: resp.candidateGeneration,
          candidateItem: item,
          fields,
          focusedFieldIndex: 0,
          firstCandidateId,
          invalid: false,
        }
      }
      return
    }

    // 无需参数的候选：先隐藏窗口再执行（launcher 瞬时工具语义）。
    // 载荷先捕获：resetSessionAndHide 会清空 query 与会话状态；执行失败由后端
    // 弹系统通知兜底（窗口已不可见），此处仅记录日志。
    const payload = {
      kind: 'candidate' as const,
      candidateId: item.id,
      actionId: targetActionId,
      queryText: query.value,
      generation: currentGeneration.value,
      candidateGeneration: currentCandidateGeneration.value,
      firstCandidateId,
    }
    resetSessionAndHide()
    try {
      await bridgeConfirm(payload)
    } catch (e) {
      console.error('[doConfirm] Search action failed:', e)
    }
  }

  /// 打开隐藏方式选择面板：先向宿主取该候选项可用的三种取值。
  /// 取值推导在宿主（前端只展示与选择），因此面板在取值就绪后才呈现。
  /// 参数：index - 目标候选项下标，省略时用当前选中项。
  /// 返回：无（取值失败经全局错误处理器提示，面板不打开）。
  async function openExcludeChooser(index?: number) {
    const idx = index ?? selectedIndex.value
    const item = results.value[idx]
    if (!item) return
    const seq = querySeq
    try {
      const options = await bridgeExcludeOptions(item.id, currentCandidateGeneration.value)
      if (seq !== querySeq || results.value[idx] !== item) return
      excludeChooser.value = {
        item,
        candidateId: item.id,
        options,
        kind: 'exact',
        keyword: options.keyword,
      }
    } catch (e) {
      console.error('[openExcludeChooser] 获取隐藏方式失败:', e)
    }
  }

  /// 关闭隐藏方式选择面板（不写入任何规则）。
  function closeExcludeChooser() {
    excludeChooser.value = null
  }

  /// 选择隐藏方式（面板点选与上下键共用的唯一写入点）。
  function selectExcludeKind(kind: ExclusionKind) {
    if (!excludeChooser.value) return
    excludeChooser.value = { ...excludeChooser.value, kind }
  }

  /// 更新关键字取值（面板输入框的唯一写入点）。
  function setExcludeKeyword(keyword: string) {
    if (!excludeChooser.value) return
    excludeChooser.value = { ...excludeChooser.value, keyword }
  }

  /// 上下键在可选隐藏方式间循环切换（无文件夹目标时跳过目录方式）。
  /// 参数：step - +1 向下 / -1 向上。
  function moveExcludeKind(step: 1 | -1) {
    if (!excludeChooser.value) return
    const kinds = availableExcludeKinds(excludeChooser.value.options)
    const next = (kinds.indexOf(excludeChooser.value.kind) + step + kinds.length) % kinds.length
    selectExcludeKind(kinds[next])
  }

  /// 提交隐藏方式：委托后端按方式追加排除规则。
  /// 面板随即关闭；结果列表由排除配置变更事件按当前查询重渲染（见 SearchView）。
  async function applyExcludeChooser() {
    const chooser = excludeChooser.value
    if (!chooser) return
    const keyword = chooser.kind === 'contains' ? chooser.keyword.trim() : ''
    // 关键字方式必须有关键字：面板已禁用确认按钮，此处兜底防止空关键字落盘。
    if (chooser.kind === 'contains' && keyword === '') return
    try {
      await bridgeExcludeCandidate({
        candidateId: chooser.candidateId,
        candidateGeneration: currentCandidateGeneration.value,
        kind: chooser.kind,
        keyword,
      })
    } catch (e) {
      console.error('[applyExcludeChooser] 隐藏候选项失败:', e)
    } finally {
      excludeChooser.value = null
    }
  }

  // ---- 行内参数模式 ----

  /// 退出行内参数模式（纯前端清理，后端模式由下一次 bridge_query 自然重置）。
  /// 有触发关键词时恢复搜索；无关键词时调用 bridge_query("") 通知后端重置。
  function exitInlineParamMode() {
    const kw = inlineParamState.value?.triggerKeyword ?? ''
    inlineParamState.value = null

    if (kw) {
      query.value = kw
      doQuery(kw)
    } else {
      doQuery('')
    }
  }

  async function confirmInlineParam() {
    if (!inlineParamState.value || parameterExpired.value) return

    const { candidateId, candidateGeneration, paramInput, userArgCount, triggerKeyword } = inlineParamState.value
    const args = parseInlineArgs(paramInput)

    if (args.length < userArgCount) {
      console.warn(`需要 ${userArgCount} 个参数，实际输入 ${args.length} 个`)
      return
    }

    // 参数已齐、必执行：先隐藏窗口再确认（成功无动作，失败由后端通知兜底）。
    // 载荷先捕获：resetSessionAndHide 会清空会话状态。
    const payload = {
      kind: 'candidate' as const,
      candidateId,
      actionId: 'execute',
      queryText: triggerKeyword,
      userArgs: args,
      generation: currentGeneration.value,
      candidateGeneration,
    }
    resetSessionAndHide()
    try {
      await bridgeConfirm(payload)
    } catch (e) {
      console.error('[confirmInlineParam] failed:', e)
    }
  }

  // ---- 参数面板模式 ----

  /// 退出参数面板模式（纯前端清理）。
  /// 后端模式由下一次 bridge_query 自然重置。
  function exitParamPanelMode() {
    paramPanelState.value = null
    doQuery('')
  }

  async function confirmParamPanel() {
    const state = paramPanelState.value
    if (!state || parameterExpired.value) return

    const { candidateId, fields } = state
    const userArgs = fields.map((f) => f.value)

    // 参数不全：聚焦首个空字段并置拒绝态（面板据此给出可见提示），
    // 否则末字段按 Enter 会静默无反应。
    const firstEmpty = userArgs.findIndex((arg) => arg.trim() === '')
    if (firstEmpty !== -1) {
      paramPanelState.value = { ...state, focusedFieldIndex: firstEmpty, invalid: true }
      return
    }

    // 参数已齐、必执行：先隐藏窗口再确认（成功无动作，失败由后端通知兜底）。
    // 载荷先捕获：resetSessionAndHide 会清空 query 与会话状态。
    const payload = {
      kind: 'candidate' as const,
      candidateId,
      actionId: 'execute',
      queryText: query.value,
      userArgs,
      generation: currentGeneration.value,
      candidateGeneration: state.candidateGeneration,
      firstCandidateId: state.firstCandidateId,
    }
    resetSessionAndHide()
    try {
      await bridgeConfirm(payload)
    } catch (e) {
      console.error('[confirmParamPanel] failed:', e)
    }
  }

  function paramPanelFocusNext() {
    if (!paramPanelState.value) return
    const { fields, focusedFieldIndex } = paramPanelState.value
    paramPanelState.value = {
      ...paramPanelState.value,
      focusedFieldIndex: Math.min(focusedFieldIndex + 1, fields.length - 1),
    }
  }

  function paramPanelFocusPrev() {
    if (!paramPanelState.value) return
    paramPanelState.value = {
      ...paramPanelState.value,
      focusedFieldIndex: Math.max(paramPanelState.value.focusedFieldIndex - 1, 0),
    }
  }

  // ---- 插件模式 ----

  /// Enter 宿主解释（confirm）：按面板状态分流——
  /// 面板已有可执行动作（如翻译成功）→ 执行默认动作（复制译文）；
  /// 否则（ready/失败/空）→ 发起确认查询（翻译或失败后重试）。
  /// 约定：插件仅在结果可执行时返回非空动作列表（translator 成功含 copy_primary，失败/ready 为空）。
  /// 确认查询在途：忽略重复 Enter（不发查询=不加序号），首次结果返回后自然显示。
  /// 「已开始翻译」提示由面板自监听 panelQueryInFlight，此处不再置任何 store 标志。
  function confirmQuery() {
    // 在途防重：确认查询在途，或面板自动查询（live 翻译）在途时忽略 Enter——
    // 避免 onInput 模式空面板/翻译在途按 Enter 触发重复 LLM 调用（回归修复）。
    if (confirmInFlight.value || panelQueryInFlight.value) return
    if (panelActions.value.length > 0) {
      doConfirm()
      return
    }
    confirmInFlight.value = true
    void doQuery(query.value, true)
  }

  /// 退出插件面板（宿主默认 Escape）：清空面板状态并回到搜索。
  /// 统一行内/全页面插件退出语义；后端模式由下一次 bridge_query 自然重置。
  function back() {
    panelType.value = null
    panelData.value = null
    panelActions.value = []
    currentPluginId.value = null
    doQuery('')
  }

  // ---- 会话管理 ----

  function hideWindow() {
    // 隐藏窗口视为放弃当前输入：取消挂起防抖，避免窗口隐藏后仍触发查询
    cancelPendingDebounce()
    bridgeHideWindow().catch((e) => console.warn('[hideWindow] Failed to hide window:', e))
  }

  function resetLocalSession() {
    // 取消未触发的防抖定时器
    cancelPendingDebounce()
    // 递增序号使所有在途响应的 seq 失效，防止慢请求盖写新状态
    querySeq++
    query.value = ''
    clearSessionState()
  }

  function resetSessionAndHide() {
    resetLocalSession()
    hideWindow()
  }

  function selectNext() {
    const n = results.value.length
    if (n === 0) return
    // 循环导航：到底自动回到开头（对齐老版 main_search_shortcut_handler 的取模语义）
    selectedIndex.value = (selectedIndex.value + 1) % n
  }

  function selectPrev() {
    const n = results.value.length
    if (n === 0) return
    // 循环导航：到顶自动回到末尾
    selectedIndex.value = selectedIndex.value <= 0 ? n - 1 : selectedIndex.value - 1
  }

  async function refreshCandidates(): Promise<number> {
    return bridgeRefreshCandidates()
  }

  /// 固定候选项到固定面板（右键「固定到面板」）：默认动作与列表回车同源。
  /// 失败抛出（调用方 toast/全局错误处理器负责反馈）。
  async function pinCandidate(candidateId: number): Promise<void> {
    const item = results.value.find((r) => r.id === candidateId)
    if (!item) throw new Error('候选项不存在')
    const actionId = item.actions.find((a) => a.isDefault)?.id ?? 'execute'
    await bridgePinCandidate({
      candidateId,
      candidateGeneration: currentCandidateGeneration.value,
      actionId,
    })
  }

  /// 执行固定项（固定面板磁贴）：先隐藏窗口再执行（launcher 瞬时工具语义）。
  /// 载荷先捕获：resetSessionAndHide 会清空 query 与会话状态；执行失败由后端
  /// 弹系统通知兜底（窗口已不可见），此处仅记录日志。
  async function executePinned(index: number, name: string, target: string) {
    const payload = { index, name, target }
    resetSessionAndHide()
    try {
      await bridgeExecutePinned(payload)
    } catch (e) {
      console.error('[executePinned] 固定项执行失败:', e)
    }
  }

  /// 取消固定：移除固定项后按当前查询重载（空查询即重绘面板）。
  /// 失败抛出（调用方 toast/全局错误处理器负责反馈）。
  async function unpinPinned(index: number): Promise<void> {
    await bridgeUnpinPinned(index)
    await doQuery(query.value)
  }

  /// 固定项排序：移动后按当前查询重载（空查询即重绘面板）。
  async function movePinned(from: number, to: number): Promise<void> {
    if (from === to) return
    await bridgeMovePinned(from, to)
    await doQuery(query.value)
  }

  /** 全量刷新插件元数据缓存（不可变更新：整体替换为新引用）。
   *  由 useKeyboardRouter 在插件列表刷新时调用，数据源为后端 plugin_list。 */
  function updatePluginMeta(
    list: Array<{ pluginId: string; name: string; icon: string | null; mode: 'inline' | 'panel' }>,
  ) {
    const next: Record<string, { name: string; icon: string | null; mode: 'inline' | 'panel' }> = {}
    for (const p of list) {
      next[p.pluginId] = { name: p.name, icon: p.icon, mode: p.mode }
    }
    pluginMeta.value = next
  }

  /// 应用后端会话状态事件（会话系统唯一事件通道）。
  /// 无条件接受：事件总是描述当前会话最新投影，按事件内容覆盖交互契约/触发模型/插件归属；
  /// 宿主会话结束（view 'none'）→ 复位本地会话，但保留 currentGeneration 单调性。
  /// generation 单调递增更新：旧代际事件不倒退。
  function applySessionState(event: SessionStateEvent) {
    if (event.generation >= currentGeneration.value) {
      currentGeneration.value = event.generation
    }
    if (event.kind === 'host') {
      // 宿主会话：无插件归属/交互契约/触发模型，清空插件侧本地状态。
      panelInteraction.value = null
      panelTriggerKeywords = []
      panelMatchModel = null
      currentPluginId.value = null
      // 会话结束（view 'none'）→ 复位本地会话；其余宿主子形态（search/inlineParam/paramPanel）
      // 不做额外副作用，展示状态由 bridge_query 响应下发。
      if (event.view === 'none') {
        resetLocalSession()
      }
      return
    }
    // 插件会话：交互契约/触发模型/归属均随事件覆盖。
    panelInteraction.value = event.interaction
    currentPluginId.value = event.pluginId
    panelMatchModel = event.inputMatch?.model ?? null
    panelTriggerKeywords =
      event.inputMatch?.model === 'keywords' ? event.inputMatch.triggerKeywords : []
    // 热键唤醒推送携带面板渲染载荷（窗口隐藏时无查询响应可依赖）：
    // 直接按事件重建插件面板会话；常规查询路径不含 panelContent，
    // 载荷仍由 bridge_query 响应下发，此处不覆盖既有面板状态。
    if (event.panelContent) {
      sessionMode.value =
        event.view === 'pluginImmersive' ? 'plugin_immersive' : 'plugin_panel'
      panelType.value = event.panelContent.panelType
      panelData.value = event.panelContent.data
      panelActions.value = event.panelContent.actions
      query.value = ''
      results.value = []
      selectedIndex.value = 0
      selectedActionIndex.value = 0
      panelQueryInFlight.value = false
      inlineParamState.value = null
      paramPanelState.value = null
    }
  }

  // 监听后端会话状态事件：会话投影每次变化推送（含插件面板路由命中、会话结束）。
  onSessionState((event) => {
    applySessionState(event)
  })

  // 采集完成后只重查正在展示的宿主列表；预热另补一次空主页查询。
  onCandidatesReady((generation) => {
    if (generation <= publishedGeneration.value) return
    publishedGeneration.value = generation
    if (generation <= currentCandidateGeneration.value || pendingQuery || debounceTimer) return
    if (quickSetupVisible.value || updateNotesVisible.value) return
    if (sessionMode.value === 'search' || (generation === 1 && sessionMode.value === 'none')) {
      closeExcludeChooser()
      void doQueryImpl(query.value, ++querySeq, false, true)
    }
  })

  // 监听图标异步回填：查询响应只读图标缓存，未命中项由后端后台下载后就地替换。
  // 候选世代不一致说明结果已被刷新，丢弃以免把旧图标贴到新结果上。
  function patchIcon(payload: IconUpdatedPayload) {
    if (payload.candidateGeneration !== currentCandidateGeneration.value) return
    const item = results.value.find((r) => r.id === payload.id)
    if (item) item.icon = payload.icon
  }
  onIconUpdated((payload) => {
    pendingQuery?.icons.push(payload)
    patchIcon(payload)
  })

  return {
    query, results, selectedIndex, selectedActionIndex, sessionMode,
    panelType, panelData, panelActions, panelInteraction,
    currentGeneration, currentCandidateGeneration, initializing, currentPluginId, pluginMeta,
    panelQueryInFlight,
    confirmInFlight,
    inlineParamState, paramPanelState, parameterExpired,
    excludeChooser, openExcludeChooser, closeExcludeChooser,
    selectExcludeKind, setExcludeKeyword, moveExcludeKind, applyExcludeChooser,
    isIdle, isHomeActive, selectedItem,
    doQuery, doConfirm, selectNext, selectPrev,
    pinCandidate, executePinned, unpinPinned, movePinned,
    refreshCandidates, fetchHomeSetting, hideWindow, updatePluginMeta,
    // 快速设置页（首次启动引导）
    quickSetupVisible, quickSetupFinishRequest, initQuickSetup, writeQuickSetupField,
    requestQuickSetupFinish, completeQuickSetup,
    // 本次更新页（升级后引导）
    updateNotesVisible, updateNotes, initUpdateNotes, dismissUpdateNotes,
    // 行内参数模式
    exitInlineParamMode, confirmInlineParam,
    // 参数面板模式
    exitParamPanelMode, confirmParamPanel, paramPanelFocusNext, paramPanelFocusPrev,
    // 宿主面板按键动作
    confirmQuery, back,
    // 会话
    applySessionState,
  }
})

/// 搜索会话 store 实例类型：在所有者模块命名，消费者按名引用（不依赖 ReturnType）。
export type SearchStore = ReturnType<typeof useSearchStore>
