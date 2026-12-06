<script setup lang="ts" generic="T extends string | number">
import { computed, onMounted, onUnmounted, shallowRef, useTemplateRef } from 'vue'

export interface DropdownOption<V extends string | number = string> {
  value: V
  label: string
  dotColor?: string
  meta?: string
}

const props = withDefaults(
  defineProps<{
    modelValue: T
    options: ReadonlyArray<DropdownOption<T>>
    placeholder?: string
    align?: 'left' | 'right'
    icon?: 'clock' | 'globe' | 'none'
  }>(),
  {
    placeholder: '请选择',
    align: 'left',
    icon: 'none',
  },
)

const emit = defineEmits<{
  'update:modelValue': [value: T]
}>()

const open = shallowRef(false)
const rootEl = useTemplateRef<HTMLDivElement>('rootEl')

const current = computed(() => props.options.find((o) => o.value === props.modelValue) || null)

function select(val: T): void {
  emit('update:modelValue', val)
  open.value = false
}

function onDocClick(e: MouseEvent): void {
  if (!open.value) return
  if (rootEl.value && !rootEl.value.contains(e.target as Node)) {
    open.value = false
  }
}

function onKeydown(e: KeyboardEvent): void {
  if (open.value && e.key === 'Escape') {
    open.value = false
  }
}

onMounted(() => {
  document.addEventListener('pointerdown', onDocClick)
  document.addEventListener('keydown', onKeydown)
})
onUnmounted(() => {
  document.removeEventListener('pointerdown', onDocClick)
  document.removeEventListener('keydown', onKeydown)
})
</script>

<template>
  <div ref="rootEl" class="ios-dd" :class="{ open }">
    <button
      type="button"
      class="ios-dd-trigger"
      :aria-expanded="open"
      aria-haspopup="listbox"
      @click="open = !open"
    >
      <svg
        v-if="props.icon === 'clock'"
        class="dd-icon"
        viewBox="0 0 16 16"
        fill="none"
        aria-hidden="true"
      >
        <circle cx="8" cy="8" r="6.2" stroke="currentColor" stroke-width="1.4" />
        <path d="M8 4.6V8.2L10.4 9.6" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
      </svg>
      <svg
        v-else-if="props.icon === 'globe'"
        class="dd-icon"
        viewBox="0 0 16 16"
        fill="none"
        aria-hidden="true"
      >
        <circle cx="8" cy="8" r="6.2" stroke="currentColor" stroke-width="1.4" />
        <ellipse cx="8" cy="8" rx="2.9" ry="6.2" stroke="currentColor" stroke-width="1.2" />
        <path d="M2.2 8H13.8" stroke="currentColor" stroke-width="1.2" />
      </svg>
      <span
        v-else-if="current?.dotColor"
        class="dd-dot"
        :style="{ background: current.dotColor }"
      />
      <span class="dd-label">{{ current?.label || props.placeholder }}</span>
      <svg class="dd-chevron" viewBox="0 0 12 12" fill="none" aria-hidden="true">
        <path
          d="M3 4.5L6 7.5L9 4.5"
          stroke="currentColor"
          stroke-width="1.5"
          stroke-linecap="round"
          stroke-linejoin="round"
        />
      </svg>
    </button>

    <Transition name="popover-spring">
      <div
        v-if="open"
        class="ios-dd-menu liquid-glass"
        :class="`align-${props.align}`"
        role="listbox"
      >
        <button
          v-for="opt in props.options"
          :key="String(opt.value)"
          type="button"
          role="option"
          class="ios-dd-item"
          :class="{ selected: opt.value === props.modelValue }"
          :aria-selected="opt.value === props.modelValue"
          @click="select(opt.value)"
        >
          <span class="dd-item-left">
            <span
              v-if="opt.dotColor"
              class="dd-dot"
              :style="{ background: opt.dotColor }"
            />
            <span>{{ opt.label }}</span>
          </span>
          <span class="dd-item-right">
            <span v-if="opt.meta" class="dd-meta mono">{{ opt.meta }}</span>
            <svg
              v-if="opt.value === props.modelValue"
              class="dd-check"
              viewBox="0 0 14 14"
              fill="none"
              aria-hidden="true"
            >
              <path
                d="M2.8 7.4L5.6 10.2L11.2 4.2"
                stroke="currentColor"
                stroke-width="1.8"
                stroke-linecap="round"
                stroke-linejoin="round"
              />
            </svg>
          </span>
        </button>
      </div>
    </Transition>
  </div>
</template>

<style scoped>
.ios-dd {
  position: relative;
  display: inline-block;
}
.ios-dd-trigger {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  height: 36px;
  padding: 0 13px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 13px;
  font-weight: 500;
  cursor: pointer;
  box-shadow: var(--shadow-sm);
  transition: border-color 160ms var(--ease), background-color 160ms var(--ease),
    transform 140ms var(--spring-press), box-shadow 180ms var(--ease);
}
.ios-dd-trigger:hover {
  border-color: var(--line-strong);
  background: var(--surface-hover);
}
.ios-dd-trigger:active {
  transform: scale(0.97);
}
.ios-dd.open .ios-dd-trigger {
  border-color: var(--accent-border);
  box-shadow: var(--focus-ring);
}
.dd-icon {
  width: 15px;
  height: 15px;
  color: var(--muted);
  flex: none;
}
.dd-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  flex: none;
}
.dd-label {
  white-space: nowrap;
}
.dd-chevron {
  width: 12px;
  height: 12px;
  color: var(--muted);
  transition: transform 240ms var(--spring-snappy);
}
.ios-dd.open .dd-chevron {
  transform: rotate(180deg);
}

.ios-dd-menu {
  position: absolute;
  top: calc(100% + 8px);
  z-index: var(--z-popover);
  min-width: 196px;
  padding: 6px;
  border-radius: 18px;
  display: flex;
  flex-direction: column;
  gap: 2px;
  transform-origin: top left;
}
.ios-dd-menu.align-left {
  left: 0;
}
.ios-dd-menu.align-right {
  right: 0;
  transform-origin: top right;
}
.ios-dd-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  width: 100%;
  padding: 8px 11px;
  border: none;
  border-radius: 12px;
  background: transparent;
  color: var(--text);
  font-size: 13px;
  font-weight: 500;
  text-align: left;
  cursor: pointer;
  transition: background-color 130ms var(--ease), transform 110ms var(--spring-press);
}
.ios-dd-item:hover {
  background: var(--surface-2);
}
.ios-dd-item:active {
  transform: scale(0.98);
}
.ios-dd-item.selected {
  color: var(--accent);
  font-weight: 600;
}
.dd-item-left,
.dd-item-right {
  display: inline-flex;
  align-items: center;
  gap: 8px;
}
.dd-meta {
  font-size: 11.5px;
  color: var(--faint);
}
.dd-check {
  width: 14px;
  height: 14px;
  color: var(--accent);
  flex: none;
}
</style>
