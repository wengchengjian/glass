<script setup lang="ts">
import { computed } from 'vue'

const props = defineProps<{
  page: number
  total: number
  size: number
}>()

const emit = defineEmits<{
  change: [page: number]
}>()

const totalPages = computed(() => Math.max(1, Math.ceil(props.total / props.size)))

const pageItems = computed<Array<number | 'ellipsis'>>(() => {
  const pages = totalPages.value
  const out: Array<number | 'ellipsis'> = []
  let ellipsisAdded = false
  for (let p = 1; p <= pages; p++) {
    if (pages > 7 && p > 2 && p < pages - 1 && Math.abs(p - props.page) > 1) {
      if (!ellipsisAdded) {
        out.push('ellipsis')
        ellipsisAdded = true
      }
      continue
    }
    ellipsisAdded = false
    out.push(p)
  }
  return out
})
</script>

<template>
  <nav v-if="totalPages > 1" class="pager" aria-label="分页导航">
    <button
      type="button"
      class="pager-btn"
      :disabled="props.page <= 1"
      @click="emit('change', props.page - 1)"
    >
      ‹
    </button>

    <template v-for="(item, idx) in pageItems" :key="`${item}-${idx}`">
      <span v-if="item === 'ellipsis'" class="pager-dots">…</span>
      <button
        v-else
        type="button"
        class="pager-btn mono"
        :class="{ active: item === props.page }"
        @click="emit('change', item)"
      >
        {{ item }}
      </button>
    </template>

    <button
      type="button"
      class="pager-btn"
      :disabled="props.page >= totalPages"
      @click="emit('change', props.page + 1)"
    >
      ›
    </button>
  </nav>
</template>

<style scoped>
.pager {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  margin-top: 22px;
  flex-wrap: wrap;
}
.pager-btn {
  min-width: 36px;
  height: 36px;
  padding: 0 11px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 13px;
  font-weight: 500;
  cursor: pointer;
  box-shadow: var(--shadow-sm);
  transition: transform 140ms var(--spring-press), border-color 140ms var(--ease),
    background-color 140ms var(--ease);
}
.pager-btn:hover:not(:disabled) {
  border-color: var(--line-strong);
  background: var(--surface-hover);
}
.pager-btn:active:not(:disabled) {
  transform: scale(0.94);
}
.pager-btn.active {
  border-color: transparent;
  background: var(--accent);
  color: #ffffff;
  font-weight: 700;
}
.pager-btn:disabled {
  opacity: 0.38;
  cursor: not-allowed;
}
.pager-dots {
  color: var(--faint);
  padding: 0 4px;
}
</style>
