<template>
  <div class="pinned-panel" data-no-drag @contextmenu.prevent>
    <div class="pinned-header">{{ $t('pinned.title') }}</div>
    <div ref="gridRef" class="pinned-grid">
      <button
        v-for="item in items"
        :key="item.targetType + ':' + item.subtitle"
        :data-index="item.index"
        type="button"
        class="pinned-tile"
        :title="item.subtitle"
        @click="launch(item.index)"
        @contextmenu.prevent.stop="onTileMenu($event, item.index)"
      >
        <img v-if="item.icon" :src="item.icon" class="pinned-icon" alt="" draggable="false" />
        <div v-else class="pinned-icon-placeholder" />
        <div class="pinned-name">{{ item.name }}</div>
      </button>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useMessage } from 'naive-ui'
import Sortable from 'sortablejs'
import { useSearchStore } from '@/stores/search-store'
import type { CtxItem } from '@/components/layout/ContextMenu.vue'

/** 固定面板单个磁贴（与后端 PinnedPanelDataDto.items 同构，键名已为 camelCase）。 */
interface PinnedItem {
  /** items 数组下标（固定面板命令的参数）。 */
  index: number
  /** 显示名称。 */
  name: string
  /** 目标值（悬停提示展示）。 */
  subtitle: string
  /** 图标 data URL（空串时前端渲染占位）。 */
  icon: string
  /** 目标类型（仅展示用，启动语义由宿主裁决）。 */
  targetType: string
}

const props = defineProps<{
  data: { items?: PinnedItem[] }
  actions: unknown[]
}>()

const emit = defineEmits<{
  (e: 'contextmenu', x: number, y: number, items: CtxItem[]): void
}>()

const searchStore = useSearchStore()
const { t } = useI18n()
const message = useMessage()

const items = computed(() => props.data?.items ?? [])
const gridRef = ref<HTMLElement | null>(null)
let sortable: Sortable | null = null

/// 面板内启动：经 bridge_execute_pinned 委托宿主执行（launcher 语义：先隐藏窗口再执行）。
async function launch(index: number) {
  const item = items.value.find((i) => i.index === index)
  if (!item) return
  await searchStore.executePinned(item.index, item.name, item.subtitle)
}

/// 磁贴右键菜单：仅提供取消固定（原生菜单已在根节点屏蔽）。
function onTileMenu(e: MouseEvent, index: number) {
  emit('contextmenu', e.clientX, e.clientY, [
    {
      key: 'unpin-from-panel',
      label: t('search.unpinFromPanel'),
      action: () => { void unpin(index) },
    },
  ])
}

async function unpin(index: number) {
  try {
    await searchStore.unpinPinned(index)
    message.success(t('search.unpinDone'))
  } catch (e) {
    console.error('[unpin] 取消固定失败:', e)
  }
}
// 左右拖拽排序（SortableJS）：落点含间隙与末尾，拖拽过程带 ghost 占位与动画；
// 读写以磁贴的稳定 index 为准（渲染顺序与后端数组一致，拖后由 movePinned 重载）。
onMounted(() => {
  const el = gridRef.value
  if (!el) return
  sortable = new Sortable(el, {
    animation: 150,
    draggable: '.pinned-tile',
    ghostClass: 'pinned-ghost',
    chosenClass: 'pinned-chosen',
    // Tauri 启用 dragDropEnabled 时替换了 WebView2 的拖放处理器，前端原生 HTML5 拖拽
    // 在 Windows 上收不到事件（见 tauri-utils WindowConfig::drag_drop_enabled 注释）。
    // 因此强制走指针事件回退实现，不使用原生 DnD。
    forceFallback: true,
    fallbackOnBody: true,
    fallbackTolerance: 3,
    fallbackClass: 'pinned-fallback',
    onEnd: (evt) => {
      // oldIndex/newIndex 是拖拽前后在渲染顺序中的位置；按位置取出稳定 index 再调后端
      // （Vue 数据不受 Sortable 的 DOM 搬移影响，仍是拖前顺序；重载后按后端顺序重渲染）。
      const { oldIndex, newIndex } = evt
      if (oldIndex == null || newIndex == null || oldIndex === newIndex) return
      const from = items.value[oldIndex]?.index
      const to = items.value[newIndex]?.index
      if (from === undefined || to === undefined || from === to) return
      void searchStore.movePinned(from, to)
    },
  })
})

onUnmounted(() => {
  sortable?.destroy()
  sortable = null
})
</script>

<style scoped>
.pinned-panel {
  padding: 16px 20px;
  overflow-y: auto;
}

.pinned-header {
  font-size: var(--font-size-md);
  font-weight: 600;
  color: var(--text-primary);
  margin-bottom: 12px;
  user-select: none;
}

.pinned-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(76px, 1fr));
  gap: 4px;
}

.pinned-tile {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  padding: 10px 4px;
  border: none;
  border-radius: var(--radius-sm);
  background: transparent;
  color: var(--text-primary);
  font-size: var(--font-size-sm);
  font-family: inherit;
  cursor: grab;
}

.pinned-tile:hover {
  background: var(--bg-secondary);
}

.pinned-tile:focus-visible {
  outline: 2px solid var(--accent-color);
  outline-offset: -2px;
}

/* SortableJS 拖拽态：被拖磁贴半透明，落点 ghost 占位 */
.pinned-tile.pinned-chosen {
  opacity: 0.45;
}

/* forceFallback 的跟随克隆体（挂在 body 上，保留 scoped 属性） */
.pinned-tile.pinned-fallback {
  cursor: grabbing;
  background: var(--bg-secondary);
  border-radius: var(--radius-sm);
  box-shadow: 0 6px 18px rgba(0, 0, 0, 0.25);
  opacity: 0.95;
}

.pinned-grid .pinned-ghost {
  background: var(--bg-secondary);
  border-radius: var(--radius-sm);
}

.pinned-ghost .pinned-icon,
.pinned-ghost .pinned-icon-placeholder,
.pinned-ghost .pinned-name {
  opacity: 0;
}

.pinned-icon {
  width: 40px;
  height: 40px;
  object-fit: contain;
  user-select: none;
  pointer-events: none;
}

.pinned-icon-placeholder {
  width: 40px;
  height: 40px;
  border-radius: var(--radius-sm);
  background: var(--bg-secondary);
  pointer-events: none;
}

.pinned-name {
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  user-select: none;
  pointer-events: none;
}
</style>
