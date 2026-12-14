<template>
  <div class="stats-view">
    <SettingsPageHeader :title="t('settings.sidebar.statistics')" />
    <div class="stats-shell">
      <n-spin v-if="loading" :size="24" class="stats-loading" />

      <template v-else>
        <section class="stats-hero">
          <span class="hero-label">{{ t('settings.statistics.accuracyLabel') }}</span>
          <span class="hero-value">{{ accuracyText }}</span>
          <span class="hero-sub">
            {{ t('settings.statistics.hits', { success: data.success, total: data.total }) }}
          </span>
        </section>

        <section class="stats-card">
          <span class="card-label">{{ t('settings.statistics.lastCandidate') }}</span>
          <span class="card-value">{{ data.lastIdentifier ?? t('settings.statistics.noRecord') }}</span>
        </section>

        <section class="stats-card stats-card-row">
          <div class="card-text">
            <span class="card-label">{{ t('settings.statistics.exportTitle') }}</span>
            <span class="card-hint">{{ t('settings.statistics.exportHint') }}</span>
          </div>
          <n-button size="small" :loading="exporting" @click="exportData">
            {{ t('settings.statistics.exportAction') }}
          </n-button>
        </section>

        <p v-if="loadError" class="stats-error">{{ loadError }}</p>
        <p v-else-if="data.total === 0" class="stats-empty">{{ t('settings.statistics.empty') }}</p>
      </template>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import SettingsPageHeader from '../components/settings/SettingsPageHeader.vue'
import { NButton, NSpin, useMessage } from 'naive-ui'
import {
  pickStatsExportPath,
  statsExportSearchAccuracy,
  statsGetSearchAccuracy,
} from '../bridge/commands'
import { onSearchAccuracyUpdated } from '../bridge/events'
import type { SearchAccuracySnapshot } from '../bridge/contract'
import { formatErrorMessage } from '../utils/errors'

const { t } = useI18n()
const message = useMessage()

const loading = ref(true)
const loadError = ref<string | null>(null)
const exporting = ref(false)
const data = ref<SearchAccuracySnapshot>({ total: 0, success: 0, lastIdentifier: null })

/** 已收到实时推送：初次快照晚到时不得覆盖更新的事件数据。 */
let liveReceived = false
/** 统计更新事件的注销句柄（卸载时调用）。 */
let unlistenStats: (() => void) | null = null

/** 首位命中率：总次数为 0 时无意义，显示占位符。 */
const accuracyText = computed(() => {
  if (data.value.total === 0) return '—'
  return `${((data.value.success / data.value.total) * 100).toFixed(1)}%`
})

/** 读取统计快照；失败时保留空数据并展示错误文案。 */
async function load() {
  loading.value = true
  loadError.value = null
  try {
    const fetched = await statsGetSearchAccuracy()
    // 事件先到说明 fetched 已过期：实时数据优先。
    if (!liveReceived) data.value = fetched
  } catch (e) {
    loadError.value = t('settings.statistics.loadFailed', { message: formatErrorMessage(e) })
  } finally {
    loading.value = false
  }
}

/** 选择落点并导出当前统计（用户取消时不发起导出）。 */
async function exportData() {
  const destPath = await pickStatsExportPath(t('settings.statistics.exportFilter'))
  if (!destPath) return
  exporting.value = true
  try {
    await statsExportSearchAccuracy(destPath)
    message.success(t('settings.statistics.exportSuccess', { path: destPath }))
  } catch (e) {
    message.error(t('settings.statistics.exportFailed', { message: formatErrorMessage(e) }))
  } finally {
    exporting.value = false
  }
}

onMounted(async () => {
  unlistenStats = await onSearchAccuracyUpdated((snapshot) => {
    liveReceived = true
    data.value = snapshot
    loading.value = false
  })
  await load()
})

onUnmounted(() => {
  unlistenStats?.()
  unlistenStats = null
})
</script>

<style scoped>
/* 顶部对齐的滚动容器：与设置页其它页面一致，内容限宽居中 */
.stats-view {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 20px 24px 28px;
  display: flex;
  flex-direction: column;
}

.stats-shell {
  display: flex;
  flex-direction: column;
  gap: 12px;
  width: 100%;
}

.stats-loading {
  padding: 24px 0;
}

.stats-hero {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 20px 24px;
  border: 1px solid var(--border-color);
  border-radius: var(--radius-md);
  background-color: var(--bg-secondary);
}

.hero-label {
  font-size: var(--font-size-base);
  color: var(--text-secondary);
}

.hero-value {
  font-size: var(--settings-display-size);
  font-weight: 600;
  color: var(--text-primary);
}

.hero-sub {
  font-size: var(--font-size-md);
  color: var(--text-secondary);
}

.stats-card {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 16px 24px;
  border: 1px solid var(--border-color);
  border-radius: var(--radius-md);
  background-color: var(--bg-secondary);
}

.stats-card-row {
  flex-direction: row;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
}

.card-text {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}

.card-label {
  font-size: var(--font-size-base);
  color: var(--text-secondary);
}

.card-hint {
  font-size: var(--font-size-sm);
  color: var(--text-secondary);
}

.card-value {
  font-size: var(--font-size-md);
  color: var(--text-primary);
  word-break: break-all;
}

.stats-empty {
  margin: 0;
  font-size: var(--font-size-md);
  color: var(--text-secondary);
}

.stats-error {
  margin: 0;
  font-size: var(--font-size-md);
  color: var(--text-error);
}
</style>
