<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const canvas = ref<HTMLCanvasElement | null>(null)

function draw(): void {
  const el = canvas.value
  if (!el) return
  const dpr = window.devicePixelRatio || 1
  const width = window.innerWidth
  const height = window.innerHeight
  el.width = Math.floor(width * dpr)
  el.height = Math.floor(height * dpr)
  el.style.width = `${width}px`
  el.style.height = `${height}px`
  const ctx = el.getContext('2d')
  if (!ctx) return
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
  ctx.clearRect(0, 0, width, height)
  const code = `T${String(auth.user?.id ?? 0).padStart(4, '0')}`
  const date = new Date().toISOString().slice(0, 10)
  const text = `${code} · ${date}`
  ctx.font = '13px ui-monospace, SFMono-Regular, Menlo, monospace'
  ctx.fillStyle = 'rgba(140, 150, 170, 0.10)'
  ctx.rotate((-24 * Math.PI) / 180)
  for (let y = -height; y < height * 2; y += 120) {
    for (let x = -width; x < width * 2; x += 280) {
      ctx.fillText(text, x, y)
    }
  }
}

onMounted(() => {
  draw()
  window.addEventListener('resize', draw)
})
onUnmounted(() => window.removeEventListener('resize', draw))
</script>

<template>
  <canvas ref="canvas" class="tenant-wm" aria-hidden="true" />
</template>

<style scoped>
.tenant-wm {
  position: fixed;
  inset: 0;
  z-index: 30;
  pointer-events: none;
  user-select: none;
}
</style>
