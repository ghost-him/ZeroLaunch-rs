import type { ComponentInfo } from '../bridge/contract'

export interface SidebarCategory {
  key: string
  label: string
  icon: string
  type: 'pipeline' | 'tabs' | 'static' | 'debug' | 'plugins-page'
  components?: ComponentInfo[]
  /** 分类内组件按分组渲染为 tab 页（外观设置使用：每分组一个 tab） */
  groupTabs?: boolean
}

/** 按 (priority, componentId) 升序排列，确保设置页 tab 顺序稳定。 */
function sortByPriority(a: ComponentInfo, b: ComponentInfo): number {
  return (a.priority ?? 50) - (b.priority ?? 50) || a.componentId.localeCompare(b.componentId)
}


export function buildSidebarItems(
  components: ComponentInfo[],
  isDebugMode: boolean,
  t: (key: string) => string,
): SidebarCategory[] {
  const core = components.filter(
    (c) =>
      c.componentType === 'Core' &&
      c.componentId !== 'candidate-registry' &&
      c.componentId !== 'bias-config' &&
      c.componentId !== 'appearance-config' &&
              c.componentId !== 'icon-override-config' &&
        c.componentId !== 'model-openai-config' &&
        c.componentId !== 'model-ollama-config',
  ).sort(sortByPriority)
  const appearance = components.filter(
    (c) => c.componentId === 'appearance-config',
  ).sort(sortByPriority)
  const iconOverride = components.filter(
    (c) => c.componentId === 'icon-override-config',
  ).sort(sortByPriority)
  const pipeline = components.filter((c) =>
    ['DataSource', 'KeywordOptimizer', 'KeywordInjector', 'SearchEngine', 'ScoreBooster', 'ActionExecutor', 'BiasRule', 'ExclusionRule'].includes(
      c.componentType,
    ),
    ).sort(sortByPriority)
  const models = components.filter(
    (c) => c.componentId === 'model-openai-config' || c.componentId === 'model-ollama-config',
  ).sort(sortByPriority)

  const items: SidebarCategory[] = [
    { key: 'category_core', label: t('settings.sidebar.general'), icon: 'settings', type: 'tabs', components: core },
        { key: 'category_appearance', label: t('settings.sidebar.appearance'), icon: 'palette', type: 'tabs', groupTabs: true, components: appearance },
    { key: 'category_models', label: t('settings.sidebar.models'), icon: 'cpu', type: 'tabs', components: models },
    { key: 'category_pipeline', label: t('settings.sidebar.pipeline'), icon: 'search', type: 'pipeline', components: pipeline },
    // 搜索准确率统计：常驻页面，展示首位命中率与最近一次启动的候选标识
    { key: 'category_statistics', label: t('settings.sidebar.statistics'), icon: 'chart', type: 'static' as const },
    // 图标总览：自定义页面（全部图标列表 + 整体重试），并承载图标覆盖配置
    {
      key: 'category_icon_gallery',
      label: t('settings.sidebar.iconGallery'),
      icon: 'grid',
      type: 'static' as const,
      components: iconOverride,
    },
    // 统一插件管理页（内置 + 第三方）：安装、运行状态与配置入口都在此页，不占侧边栏子项
    { key: 'category_plugins', label: t('settings.sidebar.plugins'), icon: 'extension', type: 'plugins-page' as const },
    // 插件市场：GitHub topic 发现与一键安装
    { key: 'category_plugin_market', label: t('settings.sidebar.pluginMarket'), icon: 'store', type: 'static' as const },
  ]

  // 仅在调试模式开启时显示
  if (isDebugMode) {
    items.push({
      key: 'category_debug',
      label: t('settings.sidebar.debug'),
      icon: 'bug',
      type: 'debug' as const,
    })
  }

  items.push({ key: 'category_about', label: t('settings.sidebar.about'), icon: 'info', type: 'static' })
  // AI 助手：独立的问答页，放末位（侧边栏底部）
  items.push({
    key: 'category_assistant',
    label: t('settings.sidebar.assistant'),
    icon: 'assistant',
    type: 'static' as const,
  })
  return items
}
