import type { FrontendPlugin } from '@/plugins/types'
import PinnedPanel from './PinnedPanel.vue'

const pinnedPanelPlugin: FrontendPlugin = {
  id: 'pinned-panel',
  name: '固定面板',
  description: '宿主固定面板渲染，匹配宿主空查询固定面板的 CustomPanel',
  version: '1.0.0',
  priority: 0,

  panelProvider: {
    matchType: 'pinned',
    component: PinnedPanel,
  },
}

export default pinnedPanelPlugin
