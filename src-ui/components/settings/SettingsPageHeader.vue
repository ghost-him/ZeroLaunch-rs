<template>
  <div class="settings-page-header">
    <div class="header-row">
      <h2>{{ title }}</h2>
      <div class="header-actions">
        <slot name="actions" />
      </div>
    </div>
    <p v-if="description" class="header-desc">{{ description }}</p>
  </div>
</template>

<script setup lang="ts">
/** 设置页统一页头：标题 + 可选描述 + 右侧操作区，字号与动态设置页保持一致。 */
defineProps<{
  title: string
  description?: string
}>()
</script>

<style scoped>
.settings-page-header {
  display: flex;
  flex-direction: column;
  gap: 4px;
  flex-shrink: 0;
  margin-bottom: 12px;
}

.header-row {
  display: flex;
  align-items: center;
  gap: 12px;
}

h2 {
  margin: 0;
  font-size: var(--settings-page-title-size);
  font-weight: 600;
  line-height: 1.3;
}

.header-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-left: auto;
}

.header-desc {
  margin: 0;
  font-size: var(--font-size-sm);
  color: var(--text-secondary);
}
</style>
