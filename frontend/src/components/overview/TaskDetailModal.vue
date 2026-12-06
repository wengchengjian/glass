<script setup lang="ts">
import { computed, shallowRef, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import { clusterApi } from '@/api'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import type { TaskDetail, TaskErrorAttempt } from '@/types/api'
import { fmtDurationMs, fmtUtcCst, taskStatusInfo, taskTypeLabel } from '@/utils/format'

const app = useAppStore()
const mappings = useMappingsStore()

const loading = shallowRef(false)
const detail = shallowRef<TaskDetail | null>(null)
const errorText = shallowRef('')
let loadSeq = 0

const open = computed(() => app.taskDetailId != null)

const attempts = computed<TaskErrorAttempt[]>(() => detail.value?.error_context?.attempts || [])
const latest = computed<TaskErrorAttempt | null>(() =>
  attempts.value.length ? attempts.value[attempts.value.length - 1] : null,
)

const phases = computed(() => {
  const a = latest.value
  if (!a) return []
  const rows = [
    { key: 'proxy_wait_ms', label: '取代理', ms: a.proxy_wait_ms ?? 0, tone: 'accent' },
    { key: 'rate_wait_ms', label: '限速等待', ms: a.rate_wait_ms ?? 0, tone: 'gold' },
    { key: 'warm_ms', label: '预热', ms: a.warm_ms ?? 0, tone: 'violet' },
    { key: 'fetch_ms', label: '请求', ms: a.fetch_ms ?? 0, tone: 'green' },
  ]
  const total = rows.reduce((sum, row) => sum + row.ms, 0)
  return rows.map((row) => ({ ...row, pct: total > 0 ? (row.ms / total) * 100 : 0 }))
})

const hasTiming = computed(() => latest.value != null)

const totalMs = computed(() => {
  const a = latest.value
  return detail.value?.duration_ms ?? a?.duration_ms ?? null
})

const target = computed(() => {
  const payload = parseJson(detail.value?.payload_json)
  const source = String(payload.source || detail.value?.source || '')
  const gid = String(payload.game_id || '')
  const parts: string[] = []
  if (source) parts.push(mappings.sourceName(source))
  if (source && gid) parts.push(mappings.gameName(source, gid))
  if (payload.page != null) parts.push(`P${payload.page}`)
  if (Array.isArray(payload.items)) parts.push(`${payload.items.length} 条`)
  return parts.join(' · ') || '—'
})

const resultSummary = computed(() => {
  const parsed = parseJson(detail.value?.result_json)
  return Object.entries(parsed)
    .map(([key, value]) => ({ key, value: formatValue(value) }))
    .filter((row) => row.value !== '')
})

function parseJson(raw?: string | null): Record<string, unknown> {
  if (!raw) return {}
  try {
    const value = JSON.parse(raw)
    return value && typeof value === 'object' && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : {}
  } catch {
    return {}
  }
}

function formatValue(value: unknown): string {
  if (value == null) return '—'
  if (Array.isArray(value)) return `${value.length} 项`
  if (typeof value === 'object') return `${Object.keys(value as object).length} 个字段`
  return String(value)
}

async function load(): Promise<void> {
  const id = app.taskDetailId
  if (id == null) return
  const seq = ++loadSeq
  loading.value = true
  errorText.value = ''
  detail.value = null
  try {
    const res = await clusterApi.taskDetail(id)
    if (seq !== loadSeq) return
    detail.value = res
  } catch (e) {
    if (seq === loadSeq) {
      errorText.value = e instanceof Error ? e.message : String(e)
    }
  } finally {
    if (seq === loadSeq) loading.value = false
  }
}

watch(
  () => app.taskDetailId,
  (id) => {
    if (id != null) void load()
  },
)
</script>

<template>
  <BaseModal :open="open" max-width="880px" aria-label="任务详情" @close="app.closeTaskDetail()">
    <div class="section-title">
      <span>任务详情</span>
      <span v-if="detail" class="sub mono">#{{ detail.id }}</span>
      <div class="btn-row head-actions">
        <button type="button" class="chip" :disabled="loading" @click="load">刷新</button>
        <button type="button" class="chip" @click="app.closeTaskDetail()">关闭</button>
      </div>
    </div>

    <div v-if="loading && !detail" class="faint modal-loading">加载中…</div>
    <div v-else-if="errorText" class="err modal-loading">{{ errorText }}</div>

    <template v-else-if="detail">
      <div class="detail-head mono">
        <span class="pill" :class="taskStatusInfo(detail.status).cls">
          {{ taskStatusInfo(detail.status).label }}
        </span>
        <span>{{ taskTypeLabel(detail.task_type) }}</span>
        <span class="faint">{{ target }}</span>
        <span class="faint">worker {{ detail.lease_owner || '—' }}</span>
        <span class="faint">{{ fmtUtcCst(detail.updated_at || detail.created_at) }}</span>
      </div>

      <div class="detail-block">
        <div class="detail-label">阶段耗时</div>
        <div v-if="hasTiming" class="phase-list">
          <div v-for="row in phases" :key="row.key" class="phase-row">
            <span class="phase-name faint">{{ row.label }}</span>
            <div class="phase-track">
              <div class="phase-fill" :class="`tone-${row.tone}`" :style="{ width: `${row.pct}%` }" />
            </div>
            <span class="phase-val mono">{{ fmtDurationMs(row.ms) }}</span>
          </div>
          <div v-if="totalMs != null" class="phase-total faint mono">
            总耗时 {{ fmtDurationMs(totalMs) }} · 第 {{ latest?.attempt ?? attempts.length }} 次尝试
          </div>
        </div>
        <div v-else class="faint">暂无阶段数据（旧任务或未上报）</div>
      </div>

      <div v-if="latest" class="detail-block">
        <div class="detail-label">执行上下文</div>
        <div class="ctx-grid mono">
          <span class="faint">阶段</span><span>{{ latest.phase || '—' }}</span>
          <span class="faint">出口</span>
          <span>{{ latest.egress || '—' }}{{ latest.proxy_used === false ? ' (直连)' : '' }}</span>
          <span class="faint">租约</span><span>{{ latest.lease_id || '—' }}</span>
          <span class="faint">信号</span><span>{{ latest.signal || '—' }}</span>
          <span class="faint">失败商品</span><span>{{ latest.failed_item_id || '—' }}</span>
          <span class="faint">需要代理</span><span>{{ detail.require_proxy ? '是' : '否' }}</span>
        </div>
      </div>

      <div v-if="attempts.length" class="detail-block">
        <div class="detail-label">尝试历史（{{ attempts.length }}）</div>
        <div class="attempt-list">
          <div v-for="(a, idx) in attempts" :key="idx" class="attempt">
            <div class="attempt-meta mono faint">
              <span class="attempt-seq">#{{ a.attempt ?? idx + 1 }}</span>
              <span v-if="a.outcome">{{ a.outcome }}</span>
              <span v-if="a.at">{{ fmtUtcCst(a.at) }}</span>
              <span v-if="a.worker_id">{{ a.worker_id }}</span>
              <span v-if="a.phase">{{ a.phase }}</span>
              <span v-if="a.egress">{{ a.egress }}</span>
              <span v-if="a.duration_ms != null">{{ fmtDurationMs(a.duration_ms) }}</span>
            </div>
            <div v-if="a.message" class="attempt-msg mono">{{ a.message }}</div>
          </div>
        </div>
      </div>

      <div v-if="resultSummary.length" class="detail-block">
        <div class="detail-label">结果摘要</div>
        <div class="ctx-grid mono">
          <template v-for="row in resultSummary" :key="row.key">
            <span class="faint">{{ row.key }}</span><span>{{ row.value }}</span>
          </template>
        </div>
      </div>
    </template>
  </BaseModal>
</template>

<style scoped>
.head-actions {
  margin-left: auto;
}
.modal-loading {
  text-align: center;
  padding: 24px 0;
}
.detail-head {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  align-items: center;
  font-size: 12px;
  margin-bottom: 14px;
}
.detail-block {
  margin-bottom: 16px;
}
.detail-label {
  font-size: 11px;
  letter-spacing: 0.08em;
  color: var(--muted);
  margin-bottom: 8px;
}
.phase-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.phase-row {
  display: grid;
  grid-template-columns: 72px 1fr 72px;
  gap: 10px;
  align-items: center;
  font-size: 12px;
}
.phase-track {
  height: 8px;
  border-radius: 4px;
  background: var(--surface-2);
  overflow: hidden;
}
.phase-fill {
  height: 100%;
  border-radius: 4px;
  min-width: 2px;
}
.tone-accent {
  background: var(--accent);
}
.tone-gold {
  background: var(--gold);
}
.tone-violet {
  background: var(--violet);
}
.tone-green {
  background: var(--green);
}
.phase-val {
  text-align: right;
}
.phase-total {
  font-size: 11px;
  margin-top: 4px;
}
.ctx-grid {
  display: grid;
  grid-template-columns: 88px 1fr;
  gap: 4px 12px;
  font-size: 12px;
}
.attempt-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.attempt {
  border-top: 1px dashed var(--line);
  padding-top: 6px;
}
.attempt:first-child {
  border-top: none;
  padding-top: 0;
}
.attempt-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  font-size: 11px;
  margin-bottom: 2px;
}
.attempt-seq {
  color: var(--text);
  font-weight: 600;
}
.attempt-msg {
  font-size: 12px;
  color: var(--red);
  white-space: pre-wrap;
  word-break: break-all;
  user-select: text;
}
</style>
