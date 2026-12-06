<script setup lang="ts" generic="T extends string | number">
import { nextTick, onMounted, onUnmounted, ref, useTemplateRef, watch } from 'vue'

export interface SegmentedOption<V extends string | number = string> {
  value: V
  label: string
  badge?: string | number
}

const props = withDefaults(
  defineProps<{
    modelValue: T
    options: ReadonlyArray<SegmentedOption<T>>
    size?: 'sm' | 'md'
    ariaLabel?: string
  }>(),
  {
    size: 'md',
    ariaLabel: '切换选项',
  },
)

const emit = defineEmits<{
  'update:modelValue': [value: T]
}>()

const trackEl = useTemplateRef<HTMLDivElement>('trackEl')
const thumbStyle = ref<{ transform: string; width: string; opacity: number }>({
  transform: 'translateX(0px)',
  width: '0px',
  opacity: 0,
})
const ready = ref(false)

let ro: ResizeObserver | null = null

function measure(): void {
  const track = trackEl.value
  if (!track) return
  const idx = props.options.findIndex((o) => o.value === props.modelValue)
  if (idx < 0) {
    thumbStyle.value = { ...thumbStyle.value, opacity: 0 }
    return
  }
  const btn = track.querySelectorAll<HTMLButtonElement>('[data-seg-btn]')[idx]
  if (!btn) return
  thumbStyle.value = {
    transform: `translateX(${btn.offsetLeft - 3}px)`,
    width: `${btn.offsetWidth}px`,
    opacity: 1,
  }
}

watch(
  () => [props.modelValue, props.options],
  async () => {
    await nextTick()
    measure()
  },
  { deep: true },
)

onMounted(async () => {
  await nextTick()
  measure()
  requestAnimationFrame(() => {
    ready.value = true
  })
  if (trackEl.value && typeof ResizeObserver !== 'undefined') {
    ro = new ResizeObserver(measure)
    ro.observe(trackEl.value)
  }
})

onUnmounted(() => {
  ro?.disconnect()
  ro = null
})
</script>

<template>
  <div
    ref="trackEl"
    class="ios-seg"
    :class="[`ios-seg--${props.size}`, { 'is-ready': ready }]"
    role="tablist"
    :aria-label="props.ariaLabel"
  >
    <span class="ios-seg-thumb" :style="thumbStyle" aria-hidden="true" />
    <button
      v-for="opt in props.options"
      :key="String(opt.value)"
      type="button"
      role="tab"
      data-seg-btn
      class="ios-seg-btn"
      :class="{ active: props.modelValue === opt.value }"
      :aria-selected="props.modelValue === opt.value"
      @click="emit('update:modelValue', opt.value)"
    >
      <span>{{ opt.label }}</span>
      <span v-if="opt.badge !== undefined && opt.badge !== ''" class="ios-seg-badge mono">
        {{ opt.badge }}
      </span>
    </button>
  </div>
</template>

<style scoped>
.ios-seg {
  position: relative;
  display: inline-flex;
  align-items: center;
  padding: 3px;
  border-radius: var(--radius-pill);
  background: var(--surface-2);
  border: 1px solid var(--line);
  max-width: 100%;
  overflow-x: auto;
  scrollbar-width: none;
}
.ios-seg::-webkit-scrollbar {
  display: none;
}
.ios-seg-thumb {
  position: absolute;
  top: 3px;
  bottom: 3px;
  left: 3px;
  border-radius: var(--radius-pill);
  background: var(--surface);
  box-shadow: 0 2px 8px rgba(15, 23, 42, 0.08), 0 0.5px 1px rgba(15, 23, 42, 0.06);
  pointer-events: none;
  z-index: 0;
}
:global(html[data-theme='dark']) .ios-seg-thumb {
  background: #3a3a3c;
  box-shadow: 0 2px 8px rgba(0, 0, 0, 0.45), inset 0 0.5px 0 rgba(255, 255, 255, 0.14);
}
.ios-seg.is-ready .ios-seg-thumb {
  transition: transform 320ms var(--spring-snappy), width 300ms var(--spring-snappy),
    opacity 160ms var(--ease);
}
.ios-seg-btn {
  position: relative;
  z-index: 1;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  height: 30px;
  padding: 0 13px;
  border: none;
  border-radius: var(--radius-pill);
  background: transparent;
  color: var(--muted);
  font-size: 13px;
  font-weight: 500;
  white-space: nowrap;
  cursor: pointer;
  transition: color 180ms var(--ease), transform 120ms var(--spring-press);
}
.ios-seg--sm .ios-seg-btn {
  height: 26px;
  padding: 0 10px;
  font-size: 12px;
}
.ios-seg-btn:hover {
  color: var(--text);
}
.ios-seg-btn:active {
  transform: scale(0.96);
}
.ios-seg-btn.active {
  color: var(--text);
  font-weight: 600;
}
.ios-seg-badge {
  font-size: 10.5px;
  font-weight: 600;
  padding: 0 5px;
  border-radius: var(--radius-pill);
  background: var(--surface-2);
  color: var(--muted);
}
.ios-seg-btn.active .ios-seg-badge {
  background: var(--accent-soft);
  color: var(--accent);
}
</style>
