<template>
  <div class="form-field" v-if="field.visible">
    <label class="field-label" v-if="showLabel">
      {{ resolveText(field.label) }}
      <span class="field-desc" v-if="field.description">
        — {{ resolveText(field.description) }}
      </span>
      <!-- 补充说明收进气泡：悬停问号才展开，不占版面 -->
      <HelpTip v-if="field.note" :text="resolveText(field.note)" />
    </label>
    <div class="field-control">
      <n-alert v-if="unsupportedReason" type="warning">
        {{ $t('settings.unsupportedSchema', { field: resolveText(field.label), reason: unsupportedReason }) }}
      </n-alert>
      <component
        v-else-if="fieldComponent"
        :is="fieldComponent"
        :field="field"
        :component-id="componentId"
        :model-value="modelValue"
        @update:model-value="emit('update:modelValue', $event)"
      />
    </div>
    <n-button
      v-if="field.link"
      class="field-link"
      size="tiny"
      text
      type="primary"
      @click="onLinkClick"
    >
      {{ resolveText(field.link.label) }}
    </n-button>
  </div>
</template>

<script setup lang="ts">
import { computed, watch, inject } from 'vue'
import type { Component } from 'vue'
import { useI18n } from 'vue-i18n'
import { resolveText } from '../../i18n'
import { NAlert, NButton } from 'naive-ui'
import { getFieldRenderInfo } from '../../utils/schemaTypes'
import type { FieldConfig } from '../../utils/schemaTypes'
import { FIELD_REVEAL_KEY } from '../../utils/fieldReveal'
import TextField from './fields/TextField.vue'
import NumberField from './fields/NumberField.vue'
import BooleanField from './fields/BooleanField.vue'
import SelectField from './fields/SelectField.vue'
import ColorField from './fields/ColorField.vue'
import MultiSelectField from './fields/MultiSelectField.vue'
import PathField from './fields/PathField.vue'
import ArrayField from './fields/ArrayField.vue'
import ImageField from './fields/ImageField.vue'
import FontField from './fields/FontField.vue'
import HotkeyField from './fields/HotkeyField.vue'
import CandidateField from './fields/CandidateField.vue'
import ObjectField from './fields/ObjectField.vue'
import HelpTip from './HelpTip.vue'

const props = withDefaults(defineProps<{
  field: FieldConfig
  componentId: string
  modelValue: unknown
  showLabel?: boolean
}>(), {
  showLabel: true,
})

const emit = defineEmits<{
  (e: 'update:modelValue', value: unknown): void
}>()
const { t } = useI18n()
const reveal = inject(FIELD_REVEAL_KEY, null)

/**
 * 解析字段链接的目标组件。
 * 聊天模型 id 形如 `<provider>/<model>`；助手模型的固定链接指向 OpenAI，
 * 当前模型属于 Ollama 时改投 Ollama 页签。
 */
function linkTargetComponent(): string {
  const link = props.field.link
  if (!link) return ''
  if (link.component !== 'model-openai-config') return link.component
  const model = typeof props.modelValue === 'string' ? props.modelValue.trim() : ''
  return model.startsWith('ollama/') ? 'model-ollama-config' : link.component
}

/** 字段跳转：确认未保存修改后切到目标组件所属分类与页签。 */
async function onLinkClick(): Promise<void> {
  const link = props.field.link
  if (!link || !reveal) return
  await reveal.navigateToComponent(linkTargetComponent(), '')
}

/** 通过 schema 工具集中解析字段渲染器和不支持原因。 */
const renderInfo = computed(() => getFieldRenderInfo(props.field))

/** 将 schema/widget 组合错误转换为本地化提示。 */
const unsupportedReason = computed<string | null>(() => {
  const info = renderInfo.value
  if (!info.error) return null
  if (info.error === 'unknownSchema') {
    return t('settings.unknownSchemaType', { type: info.schemaType })
  }
  return t('settings.unsupportedWidget', {
    schemaType: info.schemaType,
    widget: info.widgetKind ?? 'unknown',
  })
})

/** 将集中分派结果映射为 Vue 字段组件。 */
const fieldComponent = computed<Component | null>(() => {
  switch (renderInfo.value.kind) {
    case 'text': return TextField
    case 'number': return NumberField
    case 'boolean': return BooleanField
    case 'select': return SelectField
    case 'color': return ColorField
    case 'multiselect': return MultiSelectField
    case 'path': return PathField
    case 'image': return ImageField
    case 'font': return FontField
    case 'hotkey': return HotkeyField
    case 'candidate': return CandidateField
    case 'array': return ArrayField
    case 'object': return ObjectField
    default: return null
  }
})

/** 将不支持的 schema 路由记录到控制台，避免错误被静默吞掉。 */
watch(unsupportedReason, (reason) => {
  if (reason) {
    console.warn(`[settings] ${props.field.key}: ${reason}`)
  }
}, { immediate: true })
</script>

<style scoped>
.form-field {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.field-label {
  font-size: var(--font-size-sm);
  color: var(--text-primary);
}
.field-desc {
  color: var(--text-secondary);
  font-weight: 400;
}
.field-control {
  display: flex;
  flex-direction: column;
}
.field-link {
  align-self: flex-start;
}
</style>
