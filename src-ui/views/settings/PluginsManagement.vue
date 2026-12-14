<script setup lang="ts">
import { ref, computed, onMounted } from 'vue'
import { useI18n } from 'vue-i18n'
import { i18n, resolveText, type Locale } from '@/i18n'
import { refreshPluginTranslations } from '@/stores/i18n-store'
import {
  NAlert, NButton, NTag, NSpace, NText, NModal, NSwitch,
  NCode, NSpin, NEmpty, NDescriptions, NDescriptionsItem, useMessage, useDialog,
} from 'naive-ui'
import { open } from '@tauri-apps/plugin-shell'
import { useFileDropTarget } from '@/composables/useFileDrop'
import {
  pluginList, pluginReload, pluginUninstall,
  pluginInstallLocal, pluginInspectPackage, pluginGetLogs, pluginSetEnabled, pluginGetDetail,
  pickPluginZip, pickPluginDir, copyToClipboard,
} from '@/bridge/commands'
import type { PluginInfo, PluginDetail, PluginManifest, BridgeError } from '@/bridge/commands'
import { useConfigStore } from '@/stores/config-store'
import ComponentConfigLoader from '@/components/settings/ComponentConfigLoader.vue'
import SettingsPageHeader from '@/components/settings/SettingsPageHeader.vue'
import PluginIntroModal from '@/components/settings/PluginIntroModal.vue'
import PluginPackageInfo from '@/components/settings/PluginPackageInfo.vue'

const { t } = useI18n()
const message = useMessage()
const dialog = useDialog()
const configStore = useConfigStore()

/** 插件介绍弹窗（插件形态说明）显隐。 */
const showIntro = ref(false)

const pluginItems = ref<PluginInfo[]>([])
const loading = ref(false)

// 安装流程：拖拽 / 文件选择 → 确认弹窗（manifest 预检）→ pluginInstallLocal
const showInstall = ref(false)
const pendingPath = ref('')
const pendingFileName = ref('')
const installing = ref(false)
/** 安装确认弹窗内 manifest 预检：加载中 / 失败信息 / 包内 manifest（读取成功才可点「安装」）。 */
const inspectLoading = ref(false)
const inspectError = ref('')
const pendingManifest = ref<PluginManifest | null>(null)

// 配置面板：同时间只展开一个插件
const configOpenKey = ref<string | null>(null)

// Log viewer
const showLogs = ref(false)
const logPluginId = ref('')
const logContent = ref('')
const logLoading = ref(false)

// 详情查看：元数据（触发词）+ manifest
const showDetail = ref(false)
const detailLoading = ref(false)
const detailData = ref<PluginDetail | null>(null)
const showRawManifest = ref(false)
const rawManifestText = computed(() =>
  detailData.value?.manifest ? JSON.stringify(detailData.value.manifest, null, 2) : '',
)

/** 插件列表：内置与第三方统一，元数据均来自 plugin_list（插件级）。 */
const rows = computed(() => pluginItems.value)

/** 插件身份副标题：内置标「内置」，第三方展示版本与作者。 */
function pluginMeta(p: PluginInfo): string {
  if (p.kind === 'builtin') return t('settings.thirdPartyPlugins.builtin')
  return [`v${p.version}`, p.author].filter(Boolean).join(' · ')
}

/** 插件条目第二行：触发方式 + 完整输入示例（回答「这个插件怎么叫出来」）。 */
function triggerHint(plugin: PluginInfo): string {
  const parts: string[] = []
  const trigger = plugin.trigger
  if (plugin.mode === 'panel' && plugin.hotkey) {
    parts.push(`${t('settings.thirdPartyPlugins.hotkeyLabel')}：${plugin.hotkey}`)
  } else if (trigger.kind === 'keywords') {
    const label = plugin.mode === 'panel'
      ? t('settings.thirdPartyPlugins.panelKeywordLabel')
      : t('settings.thirdPartyPlugins.fieldTriggerKeywords')
    parts.push(`${label}：${trigger.keywords.join(' / ')}`)
  } else {
    parts.push(t('settings.thirdPartyPlugins.noTriggerNeeded'))
  }
  if (trigger.kind === 'description') {
    parts.push(resolveText(trigger.description))
  }
  return parts.join(' · ')
}

/** 示例渲染：末尾空白在 HTML 中会被折叠，换成可见提示，避免照抄后不触发。 */
function exampleText(example: string): string {
  const trimmed = example.trimEnd()
  return trimmed === example
    ? example
    : `${trimmed}${t('settings.thirdPartyPlugins.trailingSpaceHint')}`
}

/** 复制示例的原始文本（含末尾空格），保证粘贴后可直接触发。 */
async function handleCopyExample(example: string) {
  try {
    await copyToClipboard(example)
    message.success(t('settings.thirdPartyPlugins.copyExampleSuccess'))
  } catch (e) {
    message.error(t('settings.thirdPartyPlugins.copyExampleFailed') + ': ' + errorText(e))
  }
}

/** 插件状态标签：内置取启用态，第三方取运行时状态（仅展示差异，能力位由后端下发）。 */
function stateTag(p: PluginInfo): { type: 'success' | 'error' | 'default'; label: string } {
  if (p.kind === 'builtin') {
    return {
      type: p.enabled ? 'success' : 'default',
      label: t(p.enabled
        ? 'settings.thirdPartyPlugins.stateEnabled'
        : 'settings.thirdPartyPlugins.stateDisabled'),
    }
  }
  const running = p.state === 'running'
  return {
    type: running ? 'success' : 'error',
    label: running
      ? t('settings.thirdPartyPlugins.stateRunning')
      : t(`settings.thirdPartyPlugins.state${p.state[0].toUpperCase()}${p.state.slice(1)}`),
  }
}

/** 插件配置组件：组件 id 恒等于 plugin_id；不存在或类型不符时无配置入口。 */
function pluginConfig(pluginId: string) {
  const comp = configStore.components[pluginId]
  return comp?.componentType === 'Plugin' ? comp : null
}

/** 提取 BridgeError 的可读信息：message + traceId，便于排查。 */
function errorText(e: unknown): string {
  const err = e as BridgeError
  return err.message + (err.traceId ? ` (trace: ${err.traceId})` : '')
}

/** 刷新列表：插件（内置 + 第三方）+ 配置组件（安装/卸载会增删 ConfigManager 组件）。 */
async function loadPlugins() {
  loading.value = true
  try {
    const [plugins, _components] = await Promise.all([
      pluginList(),
      configStore.loadAllComponents(),
    ])
    pluginItems.value = plugins
    // 插件列表变化（安装/卸载/重载）后刷新合并翻译目录
    refreshPluginTranslations(i18n.global.locale.value as Locale)
  } catch (e) {
    message.error(t('settings.thirdPartyPlugins.loadListFailed') + ': ' + errorText(e))
  } finally {
    loading.value = false
  }
}

/** 整页投放目标：本页没有字段级目标，拖入的 zip / 目录直接走安装流程。 */
const pageRoot = ref<HTMLElement | null>(null)
const { isHovered: isDragging } = useFileDropTarget(pageRoot, {
  scope: 'page',
  onDrop: (paths) => handleDroppedPaths(paths.map((entry) => entry.path)),
})

/** 校验拖入路径：多文件时优先取第一个 .zip，其余忽略；单个目录直接放行（后端校验 manifest）。 */
function handleDroppedPaths(paths: string[]) {
  const zipPaths = paths.filter((p) => p.toLowerCase().endsWith('.zip'))
  const chosen = zipPaths[0] ?? (paths.length === 1 ? paths[0] : null)
  if (!chosen) {
    message.error(t('settings.thirdPartyPlugins.onlyZipOrDir'))
    return
  }
  if (zipPaths.length > 1) {
    message.warning(t('settings.thirdPartyPlugins.singleFileOnly'))
  }
  requestInstall(chosen)
}

/** 弹出安装确认弹窗并预检包内 manifest（展示真实插件信息，避免仅凭文件名误装）。 */
function requestInstall(path: string) {
  pendingPath.value = path
  pendingFileName.value = path.split(/[\\/]/).pop() ?? path
  pendingManifest.value = null
  inspectError.value = ''
  showInstall.value = true
  void inspectPendingPackage()
}

/** 预检待安装包 manifest：读取成功才允许点「安装」，失败展示原因并可重试。 */
async function inspectPendingPackage() {
  const target = pendingPath.value
  if (!target) return
  inspectLoading.value = true
  inspectError.value = ''
  pendingManifest.value = null
  try {
    const manifest = await pluginInspectPackage(target)
    // 预检期间用户已切换目标：丢弃过期响应
    if (pendingPath.value !== target) return
    pendingManifest.value = manifest
  } catch (e) {
    if (pendingPath.value !== target) return
    inspectError.value = errorText(e)
  } finally {
    if (pendingPath.value === target) inspectLoading.value = false
  }
}

/** 弹出选择框并进入安装确认流程（.zip 文件与插件目录共用同一错误处理）。 */
async function chooseInstallSource(pick: () => Promise<string | null>) {
  try {
    const selected = await pick()
    if (selected) {
      requestInstall(selected)
    }
  } catch (e) {
    message.error(t('settings.thirdPartyPlugins.installFailed') + ': ' + errorText(e))
  }
}

/** 文件选择：仅 .zip（directory 模式忽略 filters，文件与目录须拆成两个入口）。 */
function handleChooseZip() {
  return chooseInstallSource(() => pickPluginZip(t('settings.thirdPartyPlugins.zipFilterLabel')))
}

/** 目录选择：开发期未打包的插件目录。 */
function handleChooseDir() {
  return chooseInstallSource(() => pickPluginDir(t('settings.thirdPartyPlugins.chooseDir')))
}

/** 确认安装：调用后端安装并刷新列表。已安装时询问是否覆盖。 */
async function handleInstall() {
  if (!pendingPath.value || !pendingManifest.value) return
  installing.value = true
  try {
    await pluginInstallLocal(pendingPath.value)
    message.success(t('settings.thirdPartyPlugins.installSuccess'))
    showInstall.value = false
    pendingPath.value = ''
    pendingManifest.value = null
    inspectError.value = ''
    await loadPlugins()
  } catch (e) {
    const err = e as BridgeError
    if (err.code === 'ALREADY_INSTALLED') {
      // 已安装：弹出覆盖确认，确认后以 overwrite 重试
      dialog.warning({
        title: t('settings.thirdPartyPlugins.overwriteDialogTitle'),
        content: t('settings.thirdPartyPlugins.overwriteConfirmContent', { name: pendingFileName.value }),
        positiveText: t('settings.thirdPartyPlugins.overwriteConfirmPositive'),
        negativeText: t('settings.thirdPartyPlugins.installConfirmNegative'),
        onPositiveClick: async () => {
          installing.value = true
          try {
            await pluginInstallLocal(pendingPath.value, true)
            message.success(t('settings.thirdPartyPlugins.installSuccess'))
            showInstall.value = false
            pendingPath.value = ''
            pendingManifest.value = null
            inspectError.value = ''
            await loadPlugins()
          } catch (e2) {
            message.error(t('settings.thirdPartyPlugins.installFailed') + ': ' + errorText(e2))
          } finally {
            installing.value = false
          }
        },
      })
    } else if (err.code === 'COMPONENT_ID_COLLISION') {
      message.error(t('settings.thirdPartyPlugins.componentIdCollision') + ': ' + err.componentId)
    } else {
      message.error(t('settings.thirdPartyPlugins.installFailed') + ': ' + errorText(e))
    }
  } finally {
    installing.value = false
  }
}

/** 重载第三方插件。 */
async function handleReload(pluginId: string) {
  try {
    await pluginReload(pluginId)
    message.success(t('settings.thirdPartyPlugins.reloadSuccess'))
    await loadPlugins()
  } catch (e) {
    message.error(t('settings.thirdPartyPlugins.reloadFailed') + ': ' + errorText(e))
  }
}

/** 卸载第三方插件：先弹确认（卸载会停止插件并删除其原安装目录），确认后再调用后端。 */
function handleUninstall(pluginId: string, name: string) {
  dialog.warning({
    title: t('settings.thirdPartyPlugins.uninstallConfirmTitle'),
    content: t('settings.thirdPartyPlugins.uninstallConfirmContent', { name }),
    positiveText: t('settings.thirdPartyPlugins.uninstall'),
    negativeText: t('settings.thirdPartyPlugins.installConfirmNegative'),
    onPositiveClick: async () => {
      try {
        await pluginUninstall(pluginId)
        message.success(t('settings.thirdPartyPlugins.uninstallSuccess'))
        await loadPlugins()
      } catch (e) {
        message.error(t('settings.thirdPartyPlugins.uninstallFailed') + ': ' + errorText(e))
      }
    },
  })
}

/** 启用/禁用：内置与第三方统一走 plugin_set_enabled（后端按 metadata.kind 分派）。 */
async function handleToggleEnabled(row: PluginInfo, enabled: boolean) {
  try {
    await pluginSetEnabled(row.pluginId, enabled)
    // 启停会改变运行时状态与组件注册（第三方停用后子进程与配置组件均卸载），
    // 重新拉取列表与组件集合，避免残留旧状态或失效的配置入口。
    await loadPlugins()
    message.success(
      enabled
        ? t('settings.thirdPartyPlugins.toggleEnabledSuccess')
        : t('settings.thirdPartyPlugins.toggleDisabledSuccess'),
    )
  } catch (e) {
    message.error(t('settings.thirdPartyPlugins.toggleFailed') + ': ' + errorText(e))
  }
}

/** 查看插件详情：加载元数据（含触发词）+ 第三方 manifest 并弹出弹窗。 */
async function handleViewDetail(pluginId: string) {
  showDetail.value = true
  detailLoading.value = true
  detailData.value = null
  showRawManifest.value = false
  try {
    detailData.value = await pluginGetDetail(pluginId)
  } catch (e) {
    message.error(t('settings.thirdPartyPlugins.loadDetailFailed') + ': ' + errorText(e))
    showDetail.value = false
  } finally {
    detailLoading.value = false
  }
}

/** 用系统浏览器打开插件主页（webview 内 target=_blank 只会开空白窗口，须走 shell 插件）。
 *  主页来自第三方 manifest，先校验 scheme 白名单（仅 http/https），
 *  防止恶意插件经 shell open 打开 file:// 等本地资源。 */
function handleOpenHomepage(url: string) {
  let parsed: URL
  try {
    parsed = new URL(url)
  } catch {
    message.error(t('settings.thirdPartyPlugins.invalidHomepageUrl'))
    return
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    message.error(t('settings.thirdPartyPlugins.invalidHomepageUrl'))
    return
  }
  void open(parsed.toString()).catch(() => {
    message.error(t('settings.thirdPartyPlugins.openHomepageFailed'))
  })
}

/** 查看第三方插件日志。 */
async function handleViewLogs(pluginId: string) {
  logPluginId.value = pluginId
  showLogs.value = true
  logLoading.value = true
  try {
    const lines = await pluginGetLogs(pluginId, 100)
    logContent.value = lines.join('\n')
  } catch (e) {
    logContent.value = t('settings.thirdPartyPlugins.loadLogsFailed') + ': ' + errorText(e)
  } finally {
    logLoading.value = false
  }
}

/** 复制当前展示的插件日志到剪贴板（经宿主写入，成功后提示，不静默复制）。 */
async function handleCopyLogs() {
  if (!logContent.value) return
  try {
    await copyToClipboard(logContent.value)
    message.success(t('settings.thirdPartyPlugins.copyLogsSuccess'))
  } catch (e) {
    message.error(t('settings.thirdPartyPlugins.copyLogsFailed') + ': ' + errorText(e))
  }
}

onMounted(() => {
  loadPlugins()
})
</script>

<template>
  <div ref="pageRoot" class="plugins-management">
    <SettingsPageHeader :title="t('settings.thirdPartyPlugins.title')">
      <template #actions>
        <NButton type="primary" @click="handleChooseZip">
          {{ t('settings.thirdPartyPlugins.installFromFile') }}
        </NButton>
        <NButton secondary @click="handleChooseDir">
          {{ t('settings.thirdPartyPlugins.installFromDir') }}
        </NButton>
        <NButton secondary @click="showIntro = true">
          {{ t('settings.thirdPartyPlugins.intro') }}
        </NButton>
      </template>
    </SettingsPageHeader>

    <!-- 拖拽安装区（整页兜底投放：本页无字段级投放目标，拖入即走安装流程） -->
    <div class="drop-zone" :class="{ dragging: isDragging, compact: rows.length > 0 }">
      <NText depth="3">{{ t('settings.thirdPartyPlugins.dropHint') }}</NText>
      <NButton v-if="!rows.length" size="small" secondary @click="handleChooseZip">
        {{ t('settings.thirdPartyPlugins.chooseFile') }}
      </NButton>
    </div>

    <NSpin :show="loading">
      <div v-if="!rows.length" class="plugin-empty">
        <NEmpty :description="t('settings.thirdPartyPlugins.empty')" />
      </div>
      <div v-else class="plugin-list">
        <div v-for="row in rows" :key="row.pluginId" class="plugin-item">
          <div class="plugin-row">
            <div class="plugin-identity">
              <div class="plugin-name-line">
                <img
                  v-if="row.mode === 'panel' && row.icon"
                  :src="row.icon"
                  alt=""
                  class="plugin-icon"
                />
                <span class="plugin-name">{{ resolveText(row.name) }}</span>
                <NText depth="3" class="plugin-meta">{{ pluginMeta(row) }}</NText>
              </div>
              <div class="plugin-trigger-line">
                <NText depth="3">{{ triggerHint(row) }}</NText>
              </div>
              <div v-if="row.triggerExample" class="plugin-example-line">
                <NText depth="3">{{ t('settings.thirdPartyPlugins.triggerExampleLabel') }}</NText>
                <button
                  type="button"
                  class="plugin-example-chip"
                  :title="t('settings.thirdPartyPlugins.copyExampleHint')"
                  @click="handleCopyExample(row.triggerExample!)"
                >
                  <span class="plugin-example-text">{{ exampleText(row.triggerExample) }}</span>
                  <span class="plugin-example-copy">{{ t('settings.thirdPartyPlugins.copyExample') }}</span>
                </button>
              </div>
            </div>
            <NSpace align="center" :size="12" class="plugin-state">
              <NTag :type="stateTag(row).type" size="small">{{ stateTag(row).label }}</NTag>
              <NSwitch
                :value="row.enabled"
                :disabled="!row.canToggle"
                @update:value="(val: boolean) => handleToggleEnabled(row, val)"
              />
            </NSpace>
            <NSpace :size="8" class="plugin-actions">
              <NButton size="small" @click="handleViewDetail(row.pluginId)">
                {{ t('settings.thirdPartyPlugins.details') }}
              </NButton>
              <NButton
                v-if="pluginConfig(row.pluginId)"
                size="small"
                @click="configOpenKey = configOpenKey === row.pluginId ? null : row.pluginId"
              >
                {{ t('settings.thirdPartyPlugins.config') }}
              </NButton>
              <NButton
                v-if="row.canViewLogs"
                size="small"
                @click="handleViewLogs(row.pluginId)"
              >
                {{ t('settings.thirdPartyPlugins.logs') }}
              </NButton>
              <NButton
                v-if="row.canReload"
                size="small"
                @click="handleReload(row.pluginId)"
              >
                {{ t('settings.thirdPartyPlugins.reload') }}
              </NButton>
              <NButton
                v-if="row.canUninstall"
                size="small"
                type="error"
                @click="handleUninstall(row.pluginId, resolveText(row.name))"
              >
                {{ t('settings.thirdPartyPlugins.uninstall') }}
              </NButton>
            </NSpace>
          </div>
          <div v-if="configOpenKey === row.pluginId && pluginConfig(row.pluginId)" class="plugin-config">
            <ComponentConfigLoader :component="pluginConfig(row.pluginId)!" />
          </div>
        </div>
      </div>
    </NSpin>

    <!-- 安装确认弹窗：包内 manifest 预检 + 风险提示 -->
    <NModal
      v-model:show="showInstall"
      :title="t('settings.thirdPartyPlugins.installDialogTitle')"
      preset="card"
      style="width: 520px; max-width: calc(100vw - 48px);"
      @after-leave="pendingManifest = null; inspectError = ''"
    >
      <!-- 来源路径：用户拖入/选择的 zip 或目录 -->
      <NText depth="3" style="word-break: break-all;">
        {{ pendingPath }}
      </NText>

      <div
        class="install-preview"
        :style="{ minHeight: inspectLoading ? '72px' : undefined }"
      >
        <NSpin :show="inspectLoading">
          <!-- 读取失败：展示原因并可重试 -->
          <div v-if="inspectError">
            <NText type="error" style="word-break: break-all;">
              {{ t('settings.thirdPartyPlugins.inspectFailed') }}: {{ inspectError }}
            </NText>
            <NButton size="small" style="margin-top: 8px;" @click="inspectPendingPackage">
              {{ t('settings.thirdPartyPlugins.retry') }}
            </NButton>
          </div>
          <!-- 包内 manifest 信息（真实插件身份，供用户判断） -->
          <PluginPackageInfo v-else-if="pendingManifest" :manifest="pendingManifest" />
        </NSpin>
      </div>

      <!-- 权限风险提示：第三方插件与宿主同权限执行，UI 仅样式隔离 -->
      <NAlert
        style="margin-top: 16px;"
        type="warning"
        :title="t('settings.thirdPartyPlugins.installRiskTitle')"
      >
        {{ t('settings.thirdPartyPlugins.installRiskContent') }}
      </NAlert>
      <NSpace style="margin-top: 16px;" justify="end">
        <NButton :disabled="installing" @click="showInstall = false">
          {{ t('settings.thirdPartyPlugins.installConfirmNegative') }}
        </NButton>
        <NButton
          type="primary"
          :loading="installing"
          :disabled="!pendingManifest"
          @click="handleInstall"
        >
          {{ t('settings.thirdPartyPlugins.installConfirmPositive') }}
        </NButton>
      </NSpace>
    </NModal>

    <!-- 日志查看弹窗 -->
    <NModal
      v-model:show="showLogs"
      :title="t('settings.thirdPartyPlugins.logsTitle')"
      preset="card"
      style="width: 600px; max-width: calc(100vw - 48px);"
    >
      <NText depth="3" style="margin-bottom: 8px; display: block;">
        {{ t('settings.thirdPartyPlugins.logFor', { name: logPluginId }) }}
      </NText>
      <NSpin :show="logLoading">
        <div style="max-height: 360px; overflow: auto;">
          <NCode
            v-if="logContent"
            :code="logContent"
            language="text"
          />
          <NText v-else depth="3">{{ t('settings.thirdPartyPlugins.noLogs') }}</NText>
        </div>
      </NSpin>
      <template #footer>
        <NSpace justify="end">
          <NButton size="small" :disabled="!logContent" @click="handleCopyLogs">
            {{ t('settings.thirdPartyPlugins.copyLogs') }}
          </NButton>
        </NSpace>
      </template>
    </NModal>

    <!-- 插件详情弹窗：元数据（含触发词）+ 第三方 manifest -->
    <NModal
      v-model:show="showDetail"
      :title="detailData ? resolveText(detailData.name) : t('settings.thirdPartyPlugins.detailTitle')"
      preset="card"
      style="width: 640px; max-width: calc(100vw - 48px);"
      :mask-closable="false"
    >
      <NSpin :show="detailLoading">
        <div class="plugin-detail-content">
          <template v-if="detailData">
            <!-- 触发词：插件如何被唤起 -->
            <div style="margin-bottom: 12px;">
              <NText depth="3" style="margin-right: 8px;">{{ t('settings.thirdPartyPlugins.fieldTriggerKeywords') }}</NText>
              <template v-if="detailData.trigger.kind === 'keywords'">
                <NTag
                  v-for="kw in detailData.trigger.keywords"
                  :key="kw"
                  type="info"
                  size="small"
                  style="margin-right: 6px;"
                >
                  {{ kw }}
                </NTag>
              </template>
              <NText v-else depth="3">{{ t('settings.thirdPartyPlugins.noTriggerKeywords') }}</NText>
            </div>

            <NDescriptions :column="2" bordered size="small" label-placement="left">
              <NDescriptionsItem v-if="detailData.trigger.kind === 'description'" :label="t('settings.thirdPartyPlugins.fieldTriggerDescription')" :span="2">
                {{ resolveText(detailData.trigger.description) }}
              </NDescriptionsItem>
              <NDescriptionsItem :label="t('settings.thirdPartyPlugins.fieldMode')" :span="2">
                <NTag :type="detailData.mode === 'panel' ? 'primary' : 'success'" size="small">
                  {{ detailData.mode === 'panel'
                    ? t('settings.thirdPartyPlugins.panelName')
                    : t('settings.thirdPartyPlugins.inlineName') }}
                </NTag>
                <NText depth="3" style="margin-left: 8px;">
                  {{ detailData.mode === 'panel'
                    ? t('settings.thirdPartyPlugins.modePanelHint')
                    : t('settings.thirdPartyPlugins.modeInlineHint') }}
                </NText>
              </NDescriptionsItem>
              <NDescriptionsItem :label="t('settings.thirdPartyPlugins.fieldDescription')" :span="2">
                {{ resolveText(detailData.description) || t('common.notAvailable') }}
              </NDescriptionsItem>
              <NDescriptionsItem :label="t('settings.thirdPartyPlugins.fieldPluginId')">
                {{ detailData.pluginId }}
              </NDescriptionsItem>
              <NDescriptionsItem :label="t('settings.thirdPartyPlugins.colVersion')">
                {{ detailData.version }}
              </NDescriptionsItem>
              <NDescriptionsItem :label="t('settings.thirdPartyPlugins.colAuthor')">
                {{ detailData.kind === 'builtin' ? t('settings.thirdPartyPlugins.builtin') : detailData.author }}
              </NDescriptionsItem>
              <NDescriptionsItem :label="t('settings.thirdPartyPlugins.fieldLicense')">
                {{ detailData.manifest?.plugin.license || t('common.notAvailable') }}
              </NDescriptionsItem>
              <NDescriptionsItem :label="t('settings.thirdPartyPlugins.fieldPriority')">
                {{ detailData.priority }}
              </NDescriptionsItem>
              <NDescriptionsItem :label="t('settings.thirdPartyPlugins.fieldSupportedOs')" :span="2">
                {{ detailData.supportedOs.join(', ') || t('common.notAvailable') }}
              </NDescriptionsItem>
              <NDescriptionsItem
                v-if="detailData.canViewLogs"
                :label="t('settings.thirdPartyPlugins.fieldRuntimeState')"
                :span="2"
              >
                <NTag :type="detailData.state === 'running' ? 'success' : 'error'" size="small">
                  {{ detailData.state === 'running'
                    ? t('settings.thirdPartyPlugins.stateRunning')
                    : t(`settings.thirdPartyPlugins.state${detailData.state[0].toUpperCase()}${detailData.state.slice(1)}`) }}
                </NTag>
              </NDescriptionsItem>
              <NDescriptionsItem v-if="detailData.manifest" :label="t('settings.thirdPartyPlugins.fieldHomepage')" :span="2">
                <a
                  v-if="detailData.manifest.plugin.homepage"
                  :href="detailData.manifest.plugin.homepage"
                  @click.prevent="handleOpenHomepage(detailData.manifest.plugin.homepage)"
                  rel="noopener"
                >
                  {{ detailData.manifest.plugin.homepage }}
                </a>
                <template v-else>{{ t('common.notAvailable') }}</template>
              </NDescriptionsItem>
              <NDescriptionsItem v-if="detailData.manifest" :label="t('settings.thirdPartyPlugins.fieldProvides')" :span="2">
                {{ detailData.manifest.components.provides.join(', ') || t('common.notAvailable') }}
              </NDescriptionsItem>
            </NDescriptions>

            <!-- 运行信息（仅第三方插件 manifest 提供） -->
            <template v-if="detailData.manifest">
              <NText depth="3" style="display: block; margin: 16px 0 8px;">
                {{ t('settings.thirdPartyPlugins.fieldRuntime') }}
              </NText>
              <NDescriptions :column="2" bordered size="small" label-placement="left">
                <NDescriptionsItem :label="t('settings.thirdPartyPlugins.fieldCommand')" :span="2">
                  {{ detailData.manifest.runtime.command || t('common.notAvailable') }}
                </NDescriptionsItem>
                <NDescriptionsItem
                  v-if="detailData.manifest.runtime.args.length"
                  :label="t('settings.thirdPartyPlugins.fieldArgs')"
                  :span="2"
                >
                  {{ detailData.manifest.runtime.args.join(' ') }}
                </NDescriptionsItem>
                <NDescriptionsItem :label="t('settings.thirdPartyPlugins.fieldAutoRestart')">
                  {{ detailData.manifest.runtime.autoRestart
                    ? t('settings.thirdPartyPlugins.stateEnabled')
                    : t('settings.thirdPartyPlugins.stateDisabled') }}
                </NDescriptionsItem>
                <NDescriptionsItem :label="t('settings.thirdPartyPlugins.fieldStartupTimeout')">
                  {{ detailData.manifest.runtime.startupTimeout }}{{ t('common.secondsShort') }}
                </NDescriptionsItem>
                <NDescriptionsItem :label="t('settings.thirdPartyPlugins.fieldMaxRestart')">
                  {{ detailData.manifest.runtime.maxRestart }}
                </NDescriptionsItem>
              </NDescriptions>
              <!-- 原始 manifest（开发者友好，可折叠） -->
              <NButton quaternary size="small" style="margin-top: 12px;" @click="showRawManifest = !showRawManifest">
                {{ t('settings.thirdPartyPlugins.rawManifest') }}
              </NButton>
              <NCode v-if="showRawManifest" :code="rawManifestText" language="json" />
            </template>
          </template>
        </div>
      </NSpin>
    </NModal>

    <!-- 插件介绍弹窗：插件来源 + 两种形态说明 -->
    <PluginIntroModal v-model:show="showIntro" />
  </div>
</template>

<style scoped>
.plugins-management {
  flex: 1;
  min-height: 0;
  padding: 16px 24px 24px;
  overflow-y: auto;
}

.drop-zone {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 12px;
  padding: 24px;
  margin-bottom: 16px;
  border: 1px dashed var(--border-color);
  border-radius: 8px;
  transition: border-color 0.2s, background-color 0.2s;
}

.drop-zone.compact {
  flex-direction: row;
  justify-content: center;
  gap: 8px;
  padding: 8px 12px;
  margin-bottom: 12px;
}

.drop-zone.dragging {
  border-color: var(--primary-color);
  background-color: var(--primary-color-alpha);
}
.plugin-empty {
  padding: 32px 0;
}

.plugin-list {
  display: flex;
  flex-direction: column;
  border-top: 1px solid var(--border-color);
}

.plugin-item {
  padding: 12px 8px;
  border-bottom: 1px solid var(--border-color);
}

.plugin-row {
  display: flex;
  align-items: flex-start;
  gap: 16px;
}

.plugin-identity {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.plugin-name-line {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.plugin-icon {
  width: 20px;
  height: 20px;
  border-radius: 4px;
  object-fit: contain;
}

.plugin-name {
  font-weight: 500;
}

.plugin-meta,
.plugin-trigger-line {
  font-size: 12px;
  line-height: 1.5;
}

/* 示例：整块可点击复制，虚线框 + 等宽字体与普通说明区分开 */
.plugin-example-line {
  display: flex;
  align-items: center;
  gap: 6px;
  margin-top: 2px;
  font-size: 12px;
  line-height: 1.5;
}

.plugin-example-chip {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  max-width: 100%;
  padding: 2px 8px;
  border: 1px dashed var(--border-color);
  border-radius: var(--radius-sm);
  background-color: var(--bg-secondary);
  color: var(--text-primary);
  font-family: ui-monospace, SFMono-Regular, Consolas, monospace;
  font-size: var(--font-size-sm);
  cursor: pointer;
  transition: border-color 0.2s, background-color 0.2s;
}

.plugin-example-chip:hover {
  border-color: var(--primary-color);
  background-color: var(--primary-color-alpha);
}

.plugin-example-text {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.plugin-example-copy {
  flex-shrink: 0;
  color: var(--primary-color);
  font-family: inherit;
  font-size: 11px;
}

.plugin-state,
.plugin-actions {
  flex-shrink: 0;
}

.plugin-actions {
  flex-wrap: wrap;
  justify-content: flex-end;
}

.plugin-config {
  margin-top: 12px;
  padding-top: 12px;
  border-top: 1px dashed var(--border-color);
}

.plugin-detail-content {
  box-sizing: border-box;
  max-height: min(480px, calc(100vh - 160px));
  overflow-y: auto;
}

/* 安装确认弹窗 manifest 预检区：超高时弹窗内滚动 */
.install-preview {
  max-height: min(430px, calc(100vh - 360px));
  overflow-y: auto;
}
</style>
