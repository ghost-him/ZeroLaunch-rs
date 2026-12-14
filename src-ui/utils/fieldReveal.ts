import type { InjectionKey, Ref } from 'vue'

/** 待揭示的设置位置。 */
export interface FieldRevealTarget {
  componentId: string
  /** 字段 key；空串表示只定位到组件。 */
  fieldKey: string
}

export interface FieldRevealAccessor {
  /** 当前待揭示位置；null 表示无。 */
  target: Ref<FieldRevealTarget | null>
  /**
   * 请求揭示某个设置位置（会顺带切到该组件所在的分类）。
   * 返回是否找到了可显示该组件的分类；false 表示该组件不在任何分类视图里。
   */
  request: (componentId: string, fieldKey: string) => boolean
  /**
   * 跳到目标组件所在的设置分类并切到该组件页签，存在未保存修改时先确认丢弃。
   * 参数：componentId - 目标组件；fieldKey - 可选字段 key（空串表示只定位到组件）。
   * 返回：是否找到可显示该组件的分类。
   */
  navigateToComponent: (componentId: string, fieldKey?: string) => Promise<boolean>
  /** 消费并清除当前揭示目标：消费方完成定位后调用，避免页面重进时重复滚动。 */
  consume: () => void
}

export const FIELD_REVEAL_KEY: InjectionKey<FieldRevealAccessor> = Symbol('fieldReveal')
