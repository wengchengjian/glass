<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'

const props = defineProps<{
  autoRefresh: boolean
  lastUpdated: number | null
  refreshing: boolean
}>()

const emit = defineEmits<{ toggle: [] }>()

const now = ref(Date.now())
let timer = 0

onMounted(() => {
  timer = window.setInterval(() => {
    now.value = Date.now()
  }, 1000)
})

onUnmounted(() => {
  window.clearInterval(timer)
})

const label = computed(() => {
  if (props.refreshing) return '更新中…'
  if (!props.lastUpdated) return '—'
  const seconds = Math.max(0, Math.round((now.value - props.lastUpdated) / 1000))
  if (seconds < 5) return '刚刚'
  if (seconds < 60) return `${seconds}s 前`
  return `${Math.floor(seconds / 60)}m 前`
})
</script>

<template>
  <button
    type="button"
    class="live-pill"
    :class="{ paused: !autoRefresh }"
    :title="autoRefresh ? '点击暂停自动刷新' : '点击恢复自动刷新'"
    @click="emit('toggle')"
  >
    <span class="live-dot" />
    {{ autoRefresh ? '实时' : '已暂停' }} · {{ label }}
  </button>
</template>

<style scoped>
.live-pill {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  border: 1px solid var(--line);
  background: var(--surface-2);
  color: var(--muted);
  font-size: 11.5px;
  font-weight: 600;
  padding: 6px 12px;
  border-radius: 999px;
  cursor: pointer;
  font-variant-numeric: tabular-nums;
  transition: color 0.18s var(--ease), border-color 0.18s var(--ease);
}
.live-pill:hover {
  color: var(--text);
  border-color: var(--line-strong);
}
.live-pill.paused {
  color: var(--faint);
}
.live-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--green);
  animation: live-blink 2.4s ease-in-out infinite;
}
.live-pill.paused .live-dot {
  background: var(--faint);
  animation: none;
}
@keyframes live-blink {
  0%,
  100% {
    opacity: 1;
  }
  50% {
    opacity: 0.35;
  }
}
</style>
