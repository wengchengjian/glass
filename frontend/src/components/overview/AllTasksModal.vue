<script setup lang="ts">
import { computed, shallowRef, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import TasksTable from './TasksTable.vue'
import { clusterApi } from '@/api'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import type { TaskItem, TasksResponse } from '@/types/api'

const app = useAppStore()
const mappings = useMappingsStore()
const loading = shallowRef(false)
const filter = shallowRef<'all' | 'pending' | 'leased' | 'done' | 'dead'>('all')
const sourceFilter = shallowRef<string>('all')
const tasks = shallowRef<TaskItem[]>([])
const summary = shallowRef<TasksResponse['summary']>({})
let loadSeq = 0

const FILTERS = [
  { key: 'all', label: '全部' },
  { key: 'pending', label: '等待' },
  { key: 'leased', label: '执行中' },
  { key: 'done', label: '完成' },
  { key: 'dead', label: '死信' },
] as const

const sourceOptions = computed(() => {
  const keys = Object.keys(mappings.sources || {})
  const codes = keys.length ? keys : ['demo-market', 'demo-exchange']
  return [{ key: 'all', label: '全部数据源' }, ...codes.map((key) => ({ key, label: mappings.sourceName(key) }))]
})

function normalizeStatusKey(status: string): string {
  if (status === 'completed') return 'done'
  if (status === 'failed') return 'dead'
  return status
}

const filteredItems = computed(() =>
  tasks.value.filter((t) => {
    if (filter.value !== 'all' && normalizeStatusKey(t.status) !== filter.value) return false
    if (sourceFilter.value !== 'all' && t.source && t.source !== sourceFilter.value) return false
    return true
  }),
)

const summaryText = computed(() => {
  const s = summary.value
  return `等待 ${s.pending || 0} · 执行中 ${s.leased || 0} · 完成 ${s.done || 0} · 死信 ${s.dead || 0}`
})

async function load(): Promise<void> {
  const seq = ++loadSeq
  loading.value = true
  try {
    const res = await clusterApi.tasks(120, {
      status: filter.value,
      source: sourceFilter.value,
    })
    if (seq !== loadSeq) return
    tasks.value = res.items || []
    summary.value = res.summary || {}
  } catch (e) {
    if (seq === loadSeq) {
      app.notify(e instanceof Error ? e.message : '读取任务失败', 'err')
    }
  } finally {
    if (seq === loadSeq) {
      loading.value = false
    }
  }
}

watch(
  () => app.tasksModalOpen,
  (open) => {
    if (open) {
      filter.value = 'all'
      sourceFilter.value = 'all'
      void load()
    }
  },
)

watch([filter, sourceFilter], () => {
  if (app.tasksModalOpen) {
    void load()
  }
})
</script>

<template>
  <BaseModal
    :open="app.tasksModalOpen"
    max-width="960px"
    aria-label="全部任务"
    @close="app.tasksModalOpen = false"
  >
    <div class="section-title">
      <span>全部任务</span>
      <span class="sub mono">{{ summaryText }}</span>
      <div class="btn-row head-actions">
        <button type="button" class="chip" :disabled="loading" @click="load">刷新</button>
        <button type="button" class="chip" @click="app.tasksModalOpen = false">关闭</button>
      </div>
    </div>

    <div class="filter-bar">
      <div class="chips">
        <button
          v-for="f in FILTERS"
          :key="f.key"
          type="button"
          class="chip"
          :class="{ active: filter === f.key }"
          @click="filter = f.key"
        >
          {{ f.label }}
        </button>
      </div>
      <div class="chips">
        <button
          v-for="s in sourceOptions"
          :key="s.key"
          type="button"
          class="chip"
          :class="{ active: sourceFilter === s.key }"
          @click="sourceFilter = s.key"
        >
          {{ s.label }}
        </button>
      </div>
    </div>

    <div v-if="loading && !filteredItems.length" class="faint modal-loading">加载中…</div>
    <TasksTable v-else :items="filteredItems" />
  </BaseModal>
</template>

<style scoped>
.head-actions {
  margin-left: auto;
}
.filter-bar {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 16px;
  align-items: center;
  margin-bottom: 12px;
}
.modal-loading {
  text-align: center;
  padding: 24px 0;
}
</style>
