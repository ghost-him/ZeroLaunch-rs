<template>
  <div class="candidate-field">
    <n-alert v-if="!searchSource" type="warning">
      {{ $t('settings.searchActionMissing') }}
    </n-alert>
    <n-select
      v-else
      :value="selectValue"
      :options="options"
      :loading="loading"
      :disabled="field.readOnly"
      :placeholder="t('settings.candidatePlaceholder')"
      filterable
      remote
      clearable
      @search="onSearch"
      @focus="onFocus"
      @update:value="onSelect"
    />
    <div v-if="loadFailed" class="candidate-field-error">
      <span class="candidate-field-error-text">{{ t('settings.candidateLoadFailed') }}</span>
      <n-button size="tiny" quaternary type="primary" @click="loadOptions(query)">
        {{ t('settings.retry') }}
      </n-button>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { NAlert, NButton, NSelect } from 'naive-ui'
import type { SelectOption } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useConfigStore } from '../../../stores/config-store'
import { parseCandidateSearchResults, parseCandidateSelection } from '../../../utils/schemaTypes'
import type { CandidatePickOption, FieldConfig } from '../../../utils/schemaTypes'

const props = defineProps<{
  field: FieldConfig
  componentId: string
  modelValue: unknown
}>()

const emit = defineEmits<{
  (e: 'update:modelValue', value: unknown): void
}>()

const { t } = useI18n()
const configStore = useConfigStore()

/** 候选来源（字段 data action 声明），由后端 candidate-registry 提供。 */
const searchSource = computed(() => {
  const action = props.field.action
  if (!action || action.kind !== 'data') return null
  return {
    component: action.binding.component ?? props.componentId,
    action: action.binding.action,
  }
})

/** 当前选择值（存储形状 name + target_json）。 */
const selection = computed(() => parseCandidateSelection(props.modelValue))

const results = ref<CandidatePickOption[]>([])
const loading = ref(false)
const loadFailed = ref(false)
const query = ref('')
/** 搜索防抖定时器。 */
let debounceTimer: ReturnType<typeof setTimeout> | null = null
/** 请求序号：丢弃过期响应，避免慢查询覆盖新查询。 */
let requestId = 0

/** 下拉选项：搜索结果 + 当前选择（结果未包含时补一条，保证回显）。 */
const options = computed<SelectOption[]>(() => {
  const options: SelectOption[] = []
  const seen = new Set<string>()
  const current = selection.value
  if (current.target_json) {
    options.push({
      label: current.name || current.target_json,
      value: current.target_json,
    })
    seen.add(current.target_json)
  }
  for (const item of results.value) {
    if (seen.has(item.targetJson)) continue
    options.push({ label: item.name, value: item.targetJson })
    seen.add(item.targetJson)
  }
  return options
})

/** 已选目标 JSON；空串映射为 null，供 n-select 显示占位符。 */
const selectValue = computed(() => selection.value.target_json || null)

/**
 * 选择候选项：写入展示名与执行目标 JSON。
 * 参数：value - n-select 回传的执行目标 JSON，null 表示清除。
 */
function onSelect(value: string | null): void {
  if (!value) {
    emit('update:modelValue', { name: '', target_json: '' })
    return
  }
  const picked = results.value.find((item) => item.targetJson === value)
  emit('update:modelValue', {
    name: picked?.name ?? selection.value.name,
    target_json: value,
  })
}

/**
 * 通过字段声明的 data action 拉取当前已索引的候选项。
 * 参数：keyword - 搜索词，空串返回后端默认列表。
 */
async function loadOptions(keyword: string): Promise<void> {
  const source = searchSource.value
  if (!source) {
    console.warn(`[settings] ${props.field.key}: candidate search action is missing`)
    return
  }
  const id = ++requestId
  loading.value = true
  loadFailed.value = false
  try {
    const result = await configStore.executeAction(source.component, source.action, { query: keyword })
    if (id !== requestId) return
    results.value = parseCandidateSearchResults(result)
  } catch (error) {
    if (id !== requestId) return
    results.value = []
    loadFailed.value = true
    console.warn(`[settings] ${props.field.key}: 候选项搜索失败`, error)
  } finally {
    if (id === requestId) loading.value = false
  }
}

/** 输入防抖后发起搜索。 */
function onSearch(keyword: string): void {
  query.value = keyword
  if (debounceTimer) clearTimeout(debounceTimer)
  debounceTimer = setTimeout(() => {
    debounceTimer = null
    void loadOptions(keyword)
  }, 200)
}

/** 获得焦点且尚无结果时加载默认列表。 */
function onFocus(): void {
  if (results.value.length === 0) {
    void loadOptions(query.value)
  }
}

onMounted(() => {
  void loadOptions('')
})

onBeforeUnmount(() => {
  if (debounceTimer) {
    clearTimeout(debounceTimer)
    debounceTimer = null
  }
})
</script>

<style scoped>
.candidate-field {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 200px;
}
.candidate-field-error {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: var(--font-size-sm);
}
.candidate-field-error-text {
  color: var(--text-secondary);
}
</style>
