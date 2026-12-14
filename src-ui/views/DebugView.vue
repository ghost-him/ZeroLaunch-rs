<template>
  <div class="debug-view">
    <SettingsPageHeader :title="t('settings.sidebar.debug')" />
    <DebugTools />
  </div>
</template>

<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import DebugTools from '../components/debug/DebugTools.vue'
import SettingsPageHeader from '../components/settings/SettingsPageHeader.vue'

const { t } = useI18n()
</script>

<style scoped>
/* 弹性填充链：settings-content(flex column) → debug-view(flex:1 + 内层滚动) */
.debug-view {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 16px 24px 0;
}
</style>
