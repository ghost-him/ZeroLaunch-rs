<template>
  <div class="stats-view">
    <SettingsPageHeader
      :title="t('settings.sidebar.statistics')"
      :description="t('settings.statistics.description')"
    >
      <template #actions>
        <n-button
          size="small"
          :loading="exporting"
          :title="t('settings.statistics.exportHint')"
          @click="exportData"
        >
          {{ t('settings.statistics.exportAction') }}
        </n-button>
      </template>
    </SettingsPageHeader>

    <div class="stats-shell">
      <div v-if="loading" class="stats-loading">
        <n-spin :size="24" />
      </div>

      <n-alert v-else-if="loadError" type="error" show-icon>
        {{ loadError }}
      </n-alert>

      <n-card v-else-if="data.total === 0">
        <n-empty :description="t('settings.statistics.empty')">
          <template #icon>
            <ChartBar :size="40" />
          </template>
        </n-empty>
      </n-card>

      <template v-else>
        <n-card
          size="large"
          content-style="display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 24px;"
        >
          <div class="hero-copy">
            <span class="hero-label">{{ t('settings.statistics.accuracyLabel') }}</span>
            <span class="hero-value">{{ accuracyText }}</span>
            <span class="hero-sub">
              {{ t('settings.statistics.hits', { success: data.success, total: data.total }) }}
            </span>
          </div>
          <div class="hero-gauge" aria-hidden="true">
            <n-progress
              type="circle"
              :percentage="accuracyPercent"
              :stroke-width="10"
              :color="themeVars.primaryColor"
            >
              <Target :size="24" class="gauge-icon" />
            </n-progress>
          </div>
        </n-card>

        <n-card
          content-style="display: flex; flex-direction: column; gap: 10px;"
        >
          <div class="card-head">
            <span class="card-label">
              {{ t('settings.statistics.substringRateLabel') }}<HelpTip
                :text="t('settings.statistics.substringRateTip')"
              />
            </span>
            <span class="card-value">{{ substringRateText }}</span>
          </div>
          <n-progress
            type="line"
            :percentage="substringPercent"
            :height="6"
            :show-indicator="false"
            :color="themeVars.primaryColor"
          />
          <span class="card-hint">{{ substringHint }}</span>
        </n-card>

        <div class="rank-grid">
          <n-card
            class="rank-card"
            content-style="display: flex; flex-direction: column; gap: 10px;"
          >
            <span class="card-label">{{ t('settings.statistics.topLaunches') }}</span>
            <ol v-if="data.topLaunches.length > 0" class="rank-list">
              <li
                v-for="(item, index) in data.topLaunches"
                :key="`${item.candidate}-${index}`"
                class="rank-row"
              >
                <n-tag
                  class="rank-index"
                  size="small"
                  round
                  :bordered="false"
                  :type="index === 0 ? 'primary' : 'default'"
                >
                  {{ index + 1 }}
                </n-tag>
                <div class="rank-body">
                  <div class="rank-line">
                    <span class="rank-name" :title="item.candidate">{{ item.candidate }}</span>
                    <span class="rank-count">
                      {{ t('settings.statistics.launchCount', { count: item.count }) }}
                    </span>
                  </div>
                  <n-progress
                    type="line"
                    :percentage="rankPercent(item.count, topLaunchesMax)"
                    :height="4"
                    :show-indicator="false"
                    :color="themeVars.primaryColor"
                  />
                </div>
              </li>
            </ol>
            <n-text v-else depth="3" class="rank-empty">
              {{ t('settings.statistics.noRecord') }}
            </n-text>
          </n-card>

          <n-card
            class="rank-card"
            content-style="display: flex; flex-direction: column; gap: 10px;"
          >
            <span class="card-label">{{ t('settings.statistics.topNonFirstLaunches') }}</span>
            <ol v-if="data.topNonFirstLaunches.length > 0" class="rank-list">
              <li
                v-for="(item, index) in data.topNonFirstLaunches"
                :key="`${item.candidate}-${index}`"
                class="rank-row"
              >
                <n-tag
                  class="rank-index"
                  size="small"
                  round
                  :bordered="false"
                  :type="index === 0 ? 'primary' : 'default'"
                >
                  {{ index + 1 }}
                </n-tag>
                <div class="rank-body">
                  <div class="rank-line">
                    <span class="rank-name" :title="item.candidate">{{ item.candidate }}</span>
                    <span class="rank-count">
                      {{ t('settings.statistics.launchCount', { count: item.count }) }}
                    </span>
                  </div>
                  <n-progress
                    type="line"
                    :percentage="rankPercent(item.count, topNonFirstMax)"
                    :height="4"
                    :show-indicator="false"
                    :color="themeVars.errorColor"
                  />
                </div>
              </li>
            </ol>
            <n-text v-else depth="3" class="rank-empty">
              {{ t('settings.statistics.noNonFirstRecord') }}
            </n-text>
          </n-card>
        </div>
      </template>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import SettingsPageHeader from '../components/settings/SettingsPageHeader.vue'
import HelpTip from '../components/settings/HelpTip.vue'
import {
  NAlert,
  NButton,
  NCard,
  NEmpty,
  NProgress,
  NSpin,
  NTag,
  NText,
  useMessage,
  useThemeVars,
} from 'naive-ui'
import { ChartBar, Target } from 'lucide-vue-next'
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
/** Naive UI 主题变量：主色绿与错误色随浅/暗主题切换，保证与框架组件一致。 */
const themeVars = useThemeVars()

const loading = ref(true)
const loadError = ref<string | null>(null)
const exporting = ref(false)
const data = ref<SearchAccuracySnapshot>({
  total: 0,
  success: 0,
  substringMatches: 0,
  substringEligible: 0,
  topLaunches: [],
  topNonFirstLaunches: [],
})

/** 已收到实时推送：初次快照晚到时不得覆盖更新的事件数据。 */
let liveReceived = false
/** 统计更新事件的注销句柄（卸载时调用）。 */
let unlistenStats: (() => void) | null = null

/** 首位命中率：总次数为 0 时无意义，显示占位符。 */
const accuracyText = computed(() => {
  if (data.value.total === 0) return '—'
  return `${((data.value.success / data.value.total) * 100).toFixed(1)}%`
})

/** 首位命中记录中的传统算法匹配率：可比较的首位命中为 0 时显示占位符。 */
const substringRateText = computed(() => {
  if (data.value.substringEligible === 0) return '—'
  return `${((data.value.substringMatches / data.value.substringEligible) * 100).toFixed(1)}%`
})

/** 环形进度百分比（0–100），无样本时为 0。 */
const accuracyPercent = computed(() => {
  if (data.value.total === 0) return 0
  const ratio = Math.min(1, Math.max(0, data.value.success / data.value.total))
  return Number((ratio * 100).toFixed(1))
})

/** 首位命中记录中的直接子串匹配进度（0–100），无有效样本时为 0。 */
const substringPercent = computed(() => {
  if (data.value.substringEligible === 0) return 0
  const ratio = Math.min(1, Math.max(0, data.value.substringMatches / data.value.substringEligible))
  return Number((ratio * 100).toFixed(1))
})

/** 首位命中记录中未直接匹配、由匹配算法进一步联想找到的次数。 */
const substringExtra = computed(
  () => data.value.substringEligible - data.value.substringMatches,
)

/** 传统算法匹配率说明：区分无首位命中、存在智能联想与全部直接匹配三种表述。 */
const substringHint = computed(() => {
  if (data.value.substringEligible === 0) {
    return t('settings.statistics.substringHitsNoFirstHit')
  }
  const extra = substringExtra.value
  return t(
    extra > 0
      ? 'settings.statistics.substringHits'
      : 'settings.statistics.substringHitsAllDirect',
    {
      hits: data.value.substringMatches,
      eligible: data.value.substringEligible,
      extra,
    },
  )
})

/** 最常启动排行的最大次数，作为相对进度的满格基准（空列表按 1 处理避免除零）。 */
const topLaunchesMax = computed(() =>
  Math.max(1, ...data.value.topLaunches.map((item) => item.count)),
)

/** 非首位启动排行的最大次数，作为相对进度的满格基准（空列表按 1 处理避免除零）。 */
const topNonFirstMax = computed(() =>
  Math.max(1, ...data.value.topNonFirstLaunches.map((item) => item.count)),
)

/** 排行项相对榜首的进度百分比（0–100）。 */
function rankPercent(count: number, max: number): number {
  if (count <= 0) return 0
  return Number((Math.min(1, count / max) * 100).toFixed(1))
}

/** 读取统计快照；失败时展示错误文案（已收到实时推送时以实时数据为准）。 */
async function load() {
  loading.value = true
  loadError.value = null
  try {
    const fetched = await statsGetSearchAccuracy()
    // 事件先到说明 fetched 已过期：实时数据优先。
    if (!liveReceived) data.value = fetched
  } catch (e) {
    // 实时推送已到达时不再用初始化失败覆盖界面。
    if (!liveReceived) {
      loadError.value = t('settings.statistics.loadFailed', { message: formatErrorMessage(e) })
    }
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
    loadError.value = null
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
  gap: 14px;
  width: 100%;
}

.stats-loading {
  display: flex;
  justify-content: center;
  padding: 48px 0;
}

.hero-copy {
  display: flex;
  flex-direction: column;
  gap: 6px;
  flex: 1;
  min-width: 220px;
}

.hero-label {
  font-size: var(--font-size-base);
  color: var(--text-secondary);
}

.hero-value {
  font-size: var(--settings-display-size);
  font-weight: 700;
  line-height: 1.1;
  color: var(--text-primary);
  font-variant-numeric: tabular-nums;
}

.hero-sub {
  font-size: var(--font-size-md);
  color: var(--text-secondary);
}

.hero-gauge {
  display: flex;
  flex-shrink: 0;
}

.gauge-icon {
  color: var(--text-secondary);
}

.card-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 12px;
}

.card-label {
  font-size: var(--font-size-base);
  font-weight: 500;
  color: var(--text-secondary);
}

.card-value {
  font-size: var(--font-size-xl);
  font-weight: 600;
  line-height: 1.2;
  color: var(--text-primary);
  font-variant-numeric: tabular-nums;
}

.card-hint {
  font-size: var(--font-size-sm);
  line-height: 1.5;
  color: var(--text-secondary);
}

/* 两张排行卡并排；窄窗口自动堆叠 */
.rank-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(280px, 1fr));
  gap: 14px;
}

.rank-card {
  min-width: 0;
}

.rank-list {
  margin: 0;
  padding: 0;
  list-style: none;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.rank-row {
  display: flex;
  align-items: flex-start;
  gap: 10px;
}

.rank-index {
  flex-shrink: 0;
  font-variant-numeric: tabular-nums;
}

.rank-body {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 5px;
}

.rank-line {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 10px;
  font-size: var(--font-size-md);
}

.rank-name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--text-primary);
}

.rank-count {
  white-space: nowrap;
  color: var(--text-secondary);
  font-variant-numeric: tabular-nums;
}

.rank-empty {
  flex: 1;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 16px 0;
  font-size: var(--font-size-md);
}
</style>
