import { useAppStore } from '@/stores/app'

export function useCopy() {
  const app = useAppStore()

  async function copy(text: string, label = '已复制到剪贴板'): Promise<boolean> {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text)
        app.notify(label, 'ok', 2000)
        return true
      }
    } catch {
      /* fallback below */
    }
    try {
      const ta = document.createElement('textarea')
      ta.value = text
      ta.style.position = 'fixed'
      ta.style.opacity = '0'
      document.body.appendChild(ta)
      ta.select()
      document.execCommand('copy')
      ta.remove()
      app.notify(label, 'ok', 2000)
      return true
    } catch {
      app.notify('复制失败，请手动复制', 'err')
      return false
    }
  }

  return { copy }
}
