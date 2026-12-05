<template>
  <WindowFrame :immersive="uiMode === 'plugin_immersive'">
    <!-- 全页面插件模式：隐藏所有默认 UI -->
    <template v-if="uiMode === 'plugin_immersive'">
      <!-- 全页面插件内容由插件自定义面板渲染 -->
      <PluginPanelHost
        v-if="searchStore.panelType"
        :panel-type="searchStore.panelType"
        :panel-data="searchStore.panelData"
        :immersive="true"
      />
    </template>

    <!-- 其他模式：快速设置页整页接管；否则显示搜索栏 + 结果 -->
    <template v-else>
      <QuickSetupPanel
        v-if="searchStore.quickSetupVisible"
      />

      <UpdateNotesPanel
        v-else-if="searchStore.updateNotesVisible"
      />

      <template v-else>
        <SearchBar v-if="searchStore.sessionMode !== 'plugin_immersive'" ref="searchBarRef" @contextmenu="onShowCtxMenu" />

        <!-- 参数面板模式 -->
        <ParamPanel v-if="uiMode === 'param_panel'" />

        <!-- 隐藏方式选择面板（右键「不再显示」）：窗内模态态，占据结果列表位置 -->
        <ExcludeChooserPanel v-if="searchStore.excludeChooser" />

        <!-- 搜索结果列表（搜索模式或行内参数模式；主页为 isIdle 空查询会话，额外豁免） -->
        <ResultList
          v-else-if="(uiMode === 'search' || uiMode === 'inline_param') && (!searchStore.isIdle || searchStore.isHomeActive)"
          :results="searchStore.results"
          :selected-index="searchStore.selectedIndex"
          :initializing="searchStore.initializing"
          @select="searchStore.selectedIndex = $event"
          @confirm="(idx: number) => searchStore.doConfirm(idx)"
          @context-action="(idx: number, actionId: string) => searchStore.doConfirm(idx, actionId)"
          @hide-target="(idx: number) => searchStore.openExcludeChooser(idx)"
          @contextmenu="onShowCtxMenu"
        />

        <!-- 行内插件模式 -->
        <PluginPanelHost
          v-if="uiMode === 'plugin_panel' && searchStore.panelType"
          :panel-type="searchStore.panelType"
          :panel-data="searchStore.panelData"
          @contextmenu="onShowCtxMenu"
        />

        <Footer
          v-if="!searchStore.excludeChooser && (!searchStore.isIdle || searchStore.isHomeActive) && searchStore.sessionMode !== 'plugin_immersive'"
          :result-count="searchStore.results.length"
          :session-mode="searchStore.sessionMode"
          :actions="searchStore.selectedItem?.actions ?? []"
          :selected-action-index="searchStore.selectedActionIndex"
          @action-execute="(actionId: string) => searchStore.doConfirm(undefined, actionId)"
        />
      </template>
    </template>
  </WindowFrame>

  <!-- 集中管理的唯一 ContextMenu 实例 -->
  <ContextMenu
    :visible="ctxVisible"
    :x="ctxX"
    :y="ctxY"
    :items="ctxItems"
    @close="onCtxClose"
  />
</template>

<script setup lang="ts">
import { provide, ref, nextTick, h } from 'vue'
import { onMounted, onUnmounted, watch } from 'vue'
import { useNotification, useMessage, NButton } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import WindowFrame from '../components/layout/WindowFrame.vue'
import SearchBar from '../components/search/SearchBar.vue'
import ResultList from '../components/results/ResultList.vue'
import PluginPanelHost from '../components/panel/PluginPanelHost.vue'
import Footer from '../components/layout/Footer.vue'
import ContextMenu from '../components/layout/ContextMenu.vue'
import type { CtxItem } from '../components/layout/ContextMenu.vue'

import { useSearchStore } from '../stores/search-store'
import { useKeyboardRouter } from '../composables/useKeyboardRouter'
import { useWindowResize } from '../composables/useWindowResize'
import ParamPanel from '../components/search/ParamPanel.vue'
import ExcludeChooserPanel from '../components/search/ExcludeChooserPanel.vue'
import QuickSetupPanel from '../components/search/QuickSetupPanel.vue'
import UpdateNotesPanel from '../components/search/UpdateNotesPanel.vue'
import { onCandidatesReady, onConfigChanged, onShowWindow } from '../bridge/events'
import { registerErrorHandler, configGetSettings, copyToClipboard } from '../bridge/commands'
import type { BridgeError } from '../bridge/commands'
import { formatErrorTitle } from '../utils/errors'

const searchStore = useSearchStore()
const notification = useNotification()
const message = useMessage()
const { t } = useI18n()

const { uiMode } = useKeyboardRouter()
const { resizeWindow } = useWindowResize()

// ---- 集中管理的右键菜单状态 ----
const ctxVisible = ref(false)
const ctxX = ref(0)
const ctxY = ref(0)
const ctxItems = ref<CtxItem[]>([])

const isDragEnabled = ref(false)
provide('isDragEnabled', isDragEnabled)

async function loadDragSetting() {
  try {
    const settings = (await configGetSettings('window-behavior-config')) as Record<string, unknown> | null
    isDragEnabled.value = (settings?.is_enable_drag_window as boolean) ?? false
    console.log('[SearchView] Drag setting loaded:', isDragEnabled.value)
  } catch (e) {
    console.warn('[SearchView] Failed to load drag setting:', e)
  }
}

const searchBarRef = ref<InstanceType<typeof SearchBar> | null>(null)

function onShowCtxMenu(x: number, y: number, items: CtxItem[]) {
  ctxX.value = x
  ctxY.value = y
  ctxItems.value = items
  ctxVisible.value = true
}

function onCtxClose() {
  ctxVisible.value = false
  // 关闭菜单后恢复搜索栏焦点；右键项已在打开隐藏方式选择面板时让焦点归面板
  //（SearchBar 在面板打开时失焦、关闭时回焦，此处不抢占）。
  if (searchStore.excludeChooser) return
  nextTick(() => {
    searchBarRef.value?.focusInput()
  })
}

/// 整页引导关闭后回到搜索栏：恢复输入焦点；空查询且无会话时加载主页候选。
function returnToSearch() {
  nextTick(() => {
    searchBarRef.value?.focusInput()
    if (searchStore.query === '' && searchStore.sessionMode === 'none') {
      searchStore.doQuery('')
    }
  })
}

// 快速设置 / 更新说明页无论用按钮还是 Esc/Enter 关闭，都由可见状态统一归还搜索栏焦点。
watch(
  () => searchStore.quickSetupVisible,
  (visible, previous) => {
    if (previous && !visible) returnToSearch()
  },
)
watch(
  () => searchStore.updateNotesVisible,
  (visible, previous) => {
    if (previous && !visible) returnToSearch()
  },
)

let unlistenConfig: (() => void) | null = null
let unlistenShowWindow: (() => void) | null = null
let unlistenCandidatesReady: (() => void) | null = null

/** 复制错误文本到剪贴板（经宿主写入）；成功与失败均给出提示，不静默复制。 */
async function handleCopyError(text: string) {
  try {
    await copyToClipboard(text)
    message.success(t('error.copied'))
  } catch {
    message.error(t('error.copyFailed'))
  }
}

onMounted(async () => {
  // 注册全局错误处理器（必须在 n-notification-provider 后代中调用）
  registerErrorHandler((error: BridgeError) => {
    // 错误文本是反馈问题时的取证材料，而通知数秒后自动消失，故提供一键复制（成功/失败均有提示）
    const report = `${error.code}: ${error.message}`
    notification.error({
      title: formatErrorTitle(error.code, t),
      content: error.message,
      duration: 5000,
      action: () => h(
        NButton,
        { size: 'tiny', onClick: () => { void handleCopyError(report) } },
        { default: () => t('error.copy') },
      ),
    })
  })

  searchStore.fetchHomeSetting()
  await searchStore.initQuickSetup()
  await searchStore.initUpdateNotes()
  await loadDragSetting()

  unlistenConfig = await onConfigChanged((payload) => {
    // DataSource/KeywordOptimizer 变更时刷新候选项
    if (payload.componentType === 'DataSource' || payload.componentType === 'KeywordOptimizer') {
      searchStore.refreshCandidates()
    }
    // 结果排除变更（设置页增删规则 / 结果页右键隐藏）：后端在推送本事件前已完成候选重建
    // （事件顺序：dispatcher handle_config_event → 前端 config-changed），此处按当前查询
    // 重渲染即可；再显式刷新会二次递增候选项世代，使紧随其后的确认被代际校验拒绝。
    if (payload.componentType === 'ExclusionRule' && searchStore.sessionMode === 'search') {
      searchStore.doQuery(searchStore.query)
    }
    // 外观配置变更时重新计算窗口尺寸（宽度/高度/字体可能变化）
    if (payload.componentId === 'appearance-config') {
      nextTick(() => resizeWindow())
    }
    // 窗口行为变更时重新加载拖动设置并刷新常驻结果框开关
    if (payload.componentId === 'window-behavior-config') {
      loadDragSetting()
      searchStore.fetchHomeSetting()
    }
  })

  // 窗口每次被唤出时恢复输入框焦点：隐藏再显示时 DOM 焦点保留在旧元素（如 footer），
  // 不恢复则键盘输入无效，必须手动点击输入框。
  unlistenShowWindow = await onShowWindow(() => {
    // 重置右键菜单：窗口失焦隐藏时前端无 hide 事件、菜单状态残留，
    // 唤醒时先关闭菜单（不触发 onCtxClose，避免重复抢焦点，随后统一恢复输入焦点）。
    ctxVisible.value = false
    // 隐藏方式选择面板：隐藏期间会话已复位，面板持有的候选项与缓存世代均已过期
    searchStore.closeExcludeChooser()
    // 快速设置页 / 更新内容页整页接管：不恢复搜索栏焦点、不发起空查询；
    // 两页的 Esc/Enter 由整页宿主面板解释，关闭后由可见状态 watcher 归还焦点。
    if (searchStore.quickSetupVisible || searchStore.updateNotesVisible) return
    nextTick(() => {
      searchBarRef.value?.focusInput()
    })
    // 常驻结果框：空查询会话（无活动插件/参数面板）唤出时加载常用候选项主页。
    // 空查询语义由后端裁决（开关关闭时后端结束会话）；sessionMode 守卫
    // 保证插件面板等会话唤醒不被覆盖。
    if (searchStore.query === '' && searchStore.sessionMode === 'none') {
      searchStore.doQuery('')
    }
  })

  // 启动预热在后台完成：此前建立的会话可能命中空缓存（无结果/空主页），
  // 缓存就绪后重放当前输入；插件会话由插件自身节奏驱动，不在此打扰。
  unlistenCandidatesReady = await onCandidatesReady(() => {
    // 快速设置页 / 更新内容页显示期间不重放查询：页面不依赖候选列表。
    if (searchStore.quickSetupVisible || searchStore.updateNotesVisible) return
    if (searchStore.sessionMode === 'search' || searchStore.sessionMode === 'none') {
      searchStore.doQuery(searchStore.query)
    }
  })
})

onUnmounted(() => {
  unlistenConfig?.()
  unlistenShowWindow?.()
  unlistenCandidatesReady?.()
})
</script>

<style scoped>
/* SearchView is composed entirely of child components */
</style>
