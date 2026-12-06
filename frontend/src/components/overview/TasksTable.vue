<script setup lang="ts">
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import type { TaskItem } from '@/types/api'
import { fmtUtcCst, taskStatusInfo, taskTypeLabel } from '@/utils/format'

const props = defineProps<{
  items: TaskItem[]
}>()

const app = useAppStore()
const mappings = useMappingsStore()

function formatTarget(task: TaskItem): string {
  let payload: Record<string, unknown> = {}
  if (typeof task.payload === 'string') {
    try {
      payload = JSON.parse(task.payload)
    } catch {
      return '—'
    }
  } else if (task.payload && typeof task.payload === 'object') {
    payload = task.payload
  }
  const src = String(payload.source || task.source || '')
  const gid = String(payload.game_id || '')
  const parts: string[] = []
  if (src) parts.push(mappings.sourceName(src))
  if (src && gid) parts.push(mappings.gameName(src, gid))
  if (payload.page != null) parts.push(`P${payload.page}`)
  if (Array.isArray(payload.items)) parts.push(`${payload.items.length} 条`)
  return parts.join(' · ') || '—'
}

function formatDuration(ms?: number | null): string {
  if (ms == null) return '—'
  if (ms >= 1000) return `${(ms / 1000).toFixed(1)}s`
  return `${Math.round(ms)}ms`
}
</script>

<template>
  <div class="table-wrap" tabindex="0" role="region" aria-label="任务列表">
    <table class="table">
      <thead>
        <tr>
          <th>ID</th>
          <th>类型</th>
          <th>状态</th>
          <th>目标</th>
          <th class="text-right">尝试</th>
          <th class="text-right">耗时</th>
          <th>错误</th>
          <th>更新时间</th>
        </tr>
      </thead>
      <tbody>
        <tr v-if="!props.items.length">
          <td colspan="8" class="faint empty-cell">暂无任务记录</td>
        </tr>
        <tr
          v-for="t in props.items"
          :key="t.id"
          class="task-row"
          title="点击查看阶段耗时与上下文"
          @click="app.openTaskDetail(t.id)"
        >
          <td class="mono faint">#{{ t.id }}</td>
          <td>{{ taskTypeLabel(t.task_type) }}</td>
          <td>
            <span class="pill" :class="taskStatusInfo(t.status).cls">
              {{ taskStatusInfo(t.status).label }}
            </span>
          </td>
          <td>{{ formatTarget(t) }}</td>
          <td class="text-right mono">{{ t.attempts ?? 0 }}</td>
          <td class="text-right mono">{{ formatDuration(t.duration_ms) }}</td>
          <td class="err-cell" :title="t.error || t.last_error || ''">
            <span>{{ t.error || t.last_error || '—' }}</span>
          </td>
          <td class="faint mono">{{ fmtUtcCst(t.updated_at || t.created_at) }}</td>
        </tr>
      </tbody>
    </table>
  </div>
</template>

<style scoped>
.empty-cell {
  text-align: center;
  padding: 24px 0;
}
.task-row {
  cursor: pointer;
}
.task-row:hover {
  background: var(--surface-hover);
}
.err-cell {
  max-width: 280px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--red);
  font-size: 12px;
}
</style>
