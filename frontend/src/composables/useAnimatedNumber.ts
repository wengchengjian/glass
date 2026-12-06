import { onUnmounted, ref, watch, type Ref } from 'vue'

function prefersReducedMotion(): boolean {
  return (
    typeof window !== 'undefined' &&
    window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
  )
}

export function useAnimatedNumber(
  source: () => number,
  durationMs = 380,
): Ref<number> {
  const display = ref(Math.round(source() || 0))
  let rafId = 0

  const stop = () => {
    if (rafId) {
      cancelAnimationFrame(rafId)
      rafId = 0
    }
  }

  watch(
    source,
    (next) => {
      stop()
      const target = Number.isFinite(next) ? next : 0
      if (prefersReducedMotion() || durationMs <= 0) {
        display.value = Math.round(target)
        return
      }
      const startVal = display.value
      const delta = target - startVal
      if (Math.abs(delta) < 0.5) {
        display.value = Math.round(target)
        return
      }
      const startTime = performance.now()
      const step = (now: number) => {
        const t = Math.min(1, (now - startTime) / durationMs)
        const eased = 1 - Math.pow(1 - t, 3)
        display.value = Math.round(startVal + delta * eased)
        if (t < 1) {
          rafId = requestAnimationFrame(step)
        } else {
          display.value = Math.round(target)
          rafId = 0
        }
      }
      rafId = requestAnimationFrame(step)
    },
    { immediate: true },
  )

  onUnmounted(stop)
  return display
}
