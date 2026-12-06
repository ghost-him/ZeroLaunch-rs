/**
 * 设置窗口启动占位动画的收尾。
 *
 * 占位元素（#boot-splash）与样式分别位于 setting_window.html 的标记与
 * styles/bootSplash.css（HTML 外链）：模块脚本加载期间即可绘制品牌动画，避免设置窗口显示为空白。
 * 设置数据就绪后由 SettingsView 调用 dismissBootSplash() 淡出并移除。
 */

let dismissed = false

/** 淡出并移除启动占位动画；重复调用无副作用。 */
export function dismissBootSplash(): void {
  if (dismissed) return
  dismissed = true
  const el = document.getElementById('boot-splash')
  if (!el) return
  // 淡出时长由 HTML 中的 transition 定义，此处只等它结束后移除节点（避免时长双份声明）
  el.addEventListener('transitionend', () => el.remove(), { once: true })
  el.classList.add('is-hidden')
}
