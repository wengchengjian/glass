<script setup lang="ts">
import { computed, shallowRef, watch } from 'vue'
import { clusterApi } from '@/api'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import { fmtUtcCst, taskStatusInfo, taskTypeLabel } from '@/utils/format'
import type { TaskItem } from '@/types/api'

const props = defineProps<{
  tasks: TaskItem[]
  selectedSource: string
}>()

const app = useAppStore()
const mappings = useMappingsStore()

const statusFilter = shallowRef<'all' | 'pending' | 'leased' | 'done' | 'dead'>('all')
const serverTasks = shallowRef<TaskItem[] | null>(null)
const loading = shallowRef(false)
let filterSeq = 0

function normalizeStatus(status: string): string {
  if (status === 'completed') return 'done'
  if (status === 'failed') return 'dead'
  return status
}

function parsePayload(t: TaskItem): { source?: string; game_id?: string; page?: number; items?: unknown[] } {
  if (!t.payload) return {}
  if (typeof t.payload === 'string') {
    try {
      return JSON.parse(t.payload)
    } catch {
      return {}
    }
  }
  return t.payload as { source?: string; game_id?: string; page?: number; items?: unknown[] }
}

async function loadFiltered(): Promise<void> {
  if (statusFilter.value === 'all' && !props.selectedSource) {
    serverTasks.value = null
    return
  }
  const seq = ++filterSeq
  loading.value = true
  try {
    const res = await clusterApi.tasks(100, {
      status: statusFilter.value,
      source: props.selectedSource || 'all',
    })
    if (seq === filterSeq) serverTasks.value = res.items || []
  } catch {
    if (seq === filterSeq) serverTasks.value = null
  } finally {
    if (seq === filterSeq) loading.value = false
  }
}

watch([statusFilter, () => props.selectedSource], () => {
  void loadFiltered()
})

const rows = computed(() => {
  const useServer = (statusFilter.value !== 'all' || Boolean(props.selectedSource)) && serverTasks.value !== null
  const list = useServer ? serverTasks.value! : props.tasks
  return list
    .map((t) => {
      const p = parsePayload(t)
      const source = String(p.source || t.source || (t.task_type === 'detail' ? 'detail' : ''))
      const gid = String(p.game_id || '')
      const parts: string[] = []
      if (source && source !== 'detail') parts.push(mappings.sourceName(source))
      if (source && gid) parts.push(mappings.gameName(source, gid))
      if (p.page != null) parts.push(`P${p.page}`)
      if (Array.isArray(p.items)) parts.push(`${p.items.length} 条`)
      const norm = normalizeStatus(t.status)
      const dur =
        t.duration_ms == null
          ? '—'
          : t.duration_ms >= 1000
            ? `${(t.duration_ms / 1000).toFixed(1)}s`
            : `${Math.round(t.duration_ms)}ms`
      return {
        raw: t,
        source,
        norm,
        targetText: parts.join(' · ') || '—',
        typeText: taskTypeLabel(t.task_type),
        statusInfo: taskStatusInfo(norm),
        durText: dur,
        updatedShort: fmtUtcCst(t.updated_at || t.created_at),
      }
    })
    .filter((item) => {
      if (statusFilter.value !== 'all' && item.norm !== statusFilter.value) return false
      if (props.selectedSource && item.source && item.source !== props.selectedSource) return false
      return true
    })
})
</script>

<template>
  <div class="tasks-panel">
    <div class="tasks-bar">
      <div class="chips">
        <button
          v-for="st in (['all', 'pending', 'leased', 'done', 'dead'] as const)"
          :key="st"
          type="button"
          class="chip mini-btn"
          :class="{ active: statusFilter === st }"
          @click="statusFilter = st"
        >
          {{ st === 'all' ? '全部' : taskStatusInfo(st).label }}
        </button>
      </div>
      <button type="button" class="chip mini-btn" @click="app.tasksModalOpen = true">
        全部任务 ↗
      </button>
    </div>

    <div class="table-wrap">
      <table class="table">
        <thead>
          <tr>
            <th>ID</th>
            <th>类型</th>
            <th>状态</th>
            <th>目标</th>
            <th>节点</th>
            <th class="text-right">耗时</th>
            <th>错误</th>
            <th>时间</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="loading && !rows.length">
            <td colspan="8" class="faint empty-cell">查询中…</td>
          </tr>
          <tr v-else-if="!rows.length">
            <td colspan="8" class="faint empty-cell">暂无匹配的任务记录</td>
          </tr>
          <tr
            v-for="item in rows"
            :key="item.raw.id"
            class="row-click"
            @click="app.openTaskDetail(item.raw.id)"
          >
            <td class="mono faint">#{{ item.raw.id }}</td>
            <td>{{ item.typeText }}</td>
            <td>
              <span class="pill" :class="item.statusInfo.cls">{{ item.statusInfo.label }}</span>
            </td>
            <td>{{ item.targetText }}</td>
            <td class="mono faint">{{ item.raw.lease_owner || '—' }}</td>
            <td class="text-right mono">{{ item.durText }}</td>
            <td class="err-cell" :title="item.raw.error || item.raw.last_error || ''">
              {{ item.raw.error || item.raw.last_error || '—' }}
            </td>
            <td class="faint mono">{{ item.updatedShort }}</td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</template>

<style scoped>
.tasks-panel {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.tasks-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.mini-btn {
  height: 28px;
  padding: 0 11px;
  font-size: 12px;
}
.row-click {
  cursor: pointer;
}
.err-cell {
  max-width: 220px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--muted);
  font-size: 12px;
}
.empty-cell {
  text-align: center;
  padding: 28px 0;
}
</style>
