import type { ComponentInfo } from '../bridge/contract'

export interface SidebarCategory {
  key: string
  label: string
  icon: string
  /** 侧栏分组：决定菜单里显示在哪个分组标题下。 */
  group: SidebarGroup
  type: 'pipeline' | 'tabs' | 'static' | 'debug' | 'plugins-page'
  components?: ComponentInfo[]
  /** 分类内组件按分组渲染为 tab 页（外观设置使用：每分组一个 tab） */
  groupTabs?: boolean
}

/** 侧栏分组键，顺序即菜单展示顺序。 */
export type SidebarGroup = 'basic' | 'search' | 'ai' | 'extension' | 'info'

/** 分组展示顺序：菜单按此顺序渲染分组标题。 */
export const SIDEBAR_GROUP_ORDER: SidebarGroup[] = ['basic', 'search', 'ai', 'extension', 'info']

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

  // 分组顺序：基础 → 搜索与数据 → AI → 扩展 → 信息。
  // 高频配置页在上，诊断/工具页贴着搜索链路，插件与插件市场相邻，关于固定末位。
  const items: SidebarCategory[] = [
    { key: 'category_core', label: t('settings.sidebar.general'), icon: 'settings', group: 'basic', type: 'tabs', components: core },
    { key: 'category_appearance', label: t('settings.sidebar.appearance'), icon: 'palette', group: 'basic', type: 'tabs', groupTabs: true, components: appearance },
    { key: 'category_models', label: t('settings.sidebar.models'), icon: 'cpu', group: 'ai', type: 'tabs', components: models },
    // AI 助手：独立问答页，与模型管理相邻
    { key: 'category_assistant', label: t('settings.sidebar.assistant'), icon: 'assistant', group: 'ai', type: 'static' as const },
    { key: 'category_pipeline', label: t('settings.sidebar.pipeline'), icon: 'search', group: 'search', type: 'pipeline', components: pipeline },
    // 搜索准确率统计：常驻页面，展示首位命中率与最近一次启动的候选标识
    { key: 'category_statistics', label: t('settings.sidebar.statistics'), icon: 'chart', group: 'search', type: 'static' as const },
    // 图标总览：自定义页面（全部图标列表 + 整体重试），并承载图标覆盖配置
    {
      key: 'category_icon_gallery',
      label: t('settings.sidebar.iconGallery'),
      icon: 'grid',
      group: 'search',
      type: 'static' as const,
      components: iconOverride,
    },
    // 统一插件管理页（内置 + 第三方）：安装、运行状态与配置入口都在此页，不占侧边栏子项
    { key: 'category_plugins', label: t('settings.sidebar.plugins'), icon: 'extension', group: 'extension', type: 'plugins-page' as const },
    // 插件市场：GitHub topic 发现与一键安装
    { key: 'category_plugin_market', label: t('settings.sidebar.pluginMarket'), icon: 'store', group: 'extension', type: 'static' as const },
  ]

  // 仅在调试模式开启时显示
  if (isDebugMode) {
    items.push({
      key: 'category_debug',
      label: t('settings.sidebar.debug'),
      icon: 'bug',
      group: 'info',
      type: 'debug' as const,
    })
  }

  items.push({ key: 'category_about', label: t('settings.sidebar.about'), icon: 'info', group: 'info', type: 'static' })
  return items
}
