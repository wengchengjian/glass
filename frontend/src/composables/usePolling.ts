import { onMounted, onUnmounted } from 'vue'

export interface UsePollingOptions {
  intervalMs: number
  immediate?: boolean
  pauseWhenHidden?: boolean
}

export function usePolling(fn: () => void | Promise<void>, options: UsePollingOptions) {
  const { intervalMs, immediate = true, pauseWhenHidden = true } = options
  let timer: number | null = null
  let running = false

  async function tick(): Promise<void> {
    if (running) return
    if (pauseWhenHidden && document.hidden) return
    running = true
    try {
      await fn()
    } finally {
      running = false
    }
  }

  function start(): void {
    stop()
    timer = window.setInterval(() => {
      void tick()
    }, intervalMs)
  }

  function stop(): void {
    if (timer !== null) {
      window.clearInterval(timer)
      timer = null
    }
  }

  function onVisibility(): void {
    if (!pauseWhenHidden) return
    if (!document.hidden) {
      void tick()
    }
  }

  onMounted(() => {
    if (immediate) void tick()
    start()
    document.addEventListener('visibilitychange', onVisibility)
  })

  onUnmounted(() => {
    stop()
    document.removeEventListener('visibilitychange', onVisibility)
  })

  return { start, stop, refresh: tick }
}
