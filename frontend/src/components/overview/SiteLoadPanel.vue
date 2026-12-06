<script setup lang="ts">
import { computed, shallowRef } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import IosSegmented from '@/components/common/IosSegmented.vue'
import AdaptiveModal from './AdaptiveModal.vue'
import { clusterApi } from '@/api'
import { useMappingsStore } from '@/stores/mappings'
import { fmtDurationMs, fmtUtcCst, SCHEDULER_LANE_META, taskTypeLabel } from '@/utils/format'
import type {
  AdaptiveSnapshot,
  AdaptiveStatus,
  CrawlSource,
  OverviewResponse,
  SchedulerLaneMetric,
  SchedulerMetricsResponse,
  SchedulerSourceLaneMetric,
  SchedulerSourceMetric,
} from '@/types/api'

const props = defineProps<{
  metrics: SchedulerMetricsResponse | null
  tasks?: OverviewResponse['tasks']
  sources: CrawlSource[]
  isLeader: boolean
}>()

const emit = defineEmits<{
  refresh: []
}>()

const mappings = useMappingsStore()

const siteViewMode = shallowRef<'ranking' | 'heatmap'>('ranking')
const MODE_OPTIONS = [
  { value: 'ranking', label: '爬取排行' },
  { value: 'heatmap', label: '实时队列热力' },
] as const

const CANONICAL_LANES = ['detail_hot', 'detail', 'list', 'backfill_list', 'backfill_detail']

function laneMeta(lane: string): { label: string; color: string; order: number } {
  return (
    SCHEDULER_LANE_META[lane] || {
      label: taskTypeLabel(lane),
      color: '#86868b',
      order: 99,
    }
  )
}

function sourceDisplayName(code: string): string {
  if (!code) return '全局'
  const found = (props.sources || []).find((s) => s.source === code)
  return found?.name || mappings.sourceName(code)
}

// Throttle modal
const throttleOpen = shallowRef(false)
const throttleRows = shallowRef<CrawlSource[]>([])
const throttleLoading = shallowRef(false)
const throttleError = shallowRef('')
const throttleBusy = shallowRef('')

// Adaptive pacing panel
const adaptiveOpen = shallowRef(false)
const adaptive = shallowRef<AdaptiveStatus | null>(null)

const adaptiveSummary = computed(() => {
  const rows = adaptive.value?.sources ?? []
  const attempts = rows.reduce((sum, row) => sum + row.attempts, 0)
  const blocked = rows.reduce((sum, row) => sum + row.blocked, 0)
  return {
    enabled: adaptive.value?.enabled ?? false,
    auto: rows.filter((row) => row.mode === 'auto').length,
    total: rows.length,
    blockRate: attempts ? blocked / attempts : 0,
  }
})

const adaptiveChip = computed(() => {
  if (!adaptive.value) return '自适应 —'
  const summary = adaptiveSummary.value
  if (!summary.enabled) return '自适应已停用'
  return `自适应 ${summary.auto}/${summary.total} · 封禁 ${(summary.blockRate * 100).toFixed(2)}%`
})

const adaptiveChipClass = computed(() => {
  if (!adaptive.value || !adaptiveSummary.value.enabled) return 'muted'
  return adaptiveSummary.value.blockRate > 0.02 ? 'orange' : 'green'
})

async function loadAdaptive(): Promise<void> {
  try {
    adaptive.value = await clusterApi.adaptiveStatus()
  } catch {
    // Keep the previous snapshot; the modal retries when opened.
  }
}

function openAdaptive(): void {
  adaptiveOpen.value = true
  void loadAdaptive()
}

function adaptiveFor(source: string): AdaptiveSnapshot | undefined {
  return adaptive.value?.sources.find((item) => item.source === source)
}

function adaptiveState(row: CrawlSource): { label: string; cls: string } {
  const found = adaptiveFor(row.source)
  if (!found) return { label: '自适应 未汇总', cls: 'muted' }
  if (found.mode === 'auto') {
    return {
      label: found.ceiling_interval_ms
        ? `自适应 自动 · ceiling ${found.ceiling_interval_ms}ms`
        : '自适应 自动 · 待学习',
      cls: 'blue',
    }
  }
  if (found.mode === 'observe') {
    const suggested = found.ceiling_interval_ms ?? found.suggested_interval_ms
    return {
      label: suggested ? `自适应 观察 · 建议 ${suggested}ms` : '自适应 观察',
      cls: 'gray',
    }
  }
  return { label: '自适应 关闭', cls: 'muted' }
}

const RATE_OPTIONS = [
  { value: 0, label: '默认' },
  { value: 400, label: '400ms' },
  { value: 500, label: '500ms' },
  { value: 600, label: '600ms' },
  { value: 800, label: '800ms' },
  { value: 1000, label: '1s' },
  { value: 1200, label: '1.2s' },
  { value: 1600, label: '1.6s' },
  { value: 2400, label: '2.4s' },
  { value: 3600, label: '3.6s' },
  { value: 6000, label: '6s' },
]

async function loadThrottleRows(): Promise<void> {
  throttleLoading.value = true
  throttleError.value = ''
  try {
    throttleRows.value = (await clusterApi.crawlSources()).items
  } catch (e) {
    throttleError.value = e instanceof Error ? e.message : String(e)
  } finally {
    throttleLoading.value = false
  }
}

function openThrottle(): void {
  throttleOpen.value = true
  void loadThrottleRows()
  void loadAdaptive()
}

function pendingFor(source: string): number {
  return props.metrics?.by_source.find((row) => row.source === source)?.pending ?? 0
}

const HEALTH_REASON_LABEL: Record<string, string> = {
  waf: '反爬拦截',
  fatal: '解析/请求失败',
  auth_expired: '登录态失效',
}

function healthReasonLabel(reason?: string | null): string {
  if (!reason) return ''
  return HEALTH_REASON_LABEL[reason] ?? reason
}

function throttleState(row: CrawlSource): { label: string; cls: string } {
  if (!row.enabled) return { label: '已暂停', cls: 'gray' }
  if (row.health === 'broken') {
    const reason = healthReasonLabel(row.health_reason)
    return {
      label: reason ? `不可爬取（${reason}），已暂停` : '不可爬取，已暂停',
      cls: 'red',
    }
  }
  if (row.cooldown_active) {
    return {
      label: `冷却至 ${fmtUtcCst(row.cooldown_until, { date: false, seconds: false })}`,
      cls: 'orange',
    }
  }
  if (row.health === 'degraded') {
    const reason = healthReasonLabel(row.health_reason)
    return { label: reason ? `降级（${reason}）` : '降级', cls: 'orange' }
  }
  if (row.health === 'healthy') return { label: '运行中', cls: 'green' }
  return { label: '待观测', cls: 'gray' }
}

function rateOptions(row: CrawlSource) {
  const builtin = row.rate_ms_default
  const cur = row.rate_ms || 0
  const adaptiveRow = adaptiveFor(row.source)
  const adaptiveCeiling =
    adaptiveRow?.mode === 'auto' ? adaptiveRow.ceiling_interval_ms : null
  // The select sets the operator base interval; auto mode accelerates from that
  // base toward the learned ceiling, so show both values on the selected option.
  const withCeiling = (value: number, label: string) =>
    value === cur && adaptiveCeiling ? `${label} → 自适应 ${adaptiveCeiling}ms` : label
  const opts = RATE_OPTIONS.map((opt) => ({
    value: opt.value,
    label: withCeiling(
      opt.value,
      opt.value === 0 && builtin ? `默认 (${fmtDurationMs(builtin)})` : opt.label,
    ),
  }))
  if (cur && !RATE_OPTIONS.some((o) => o.value === cur)) {
    return [...opts, { value: cur, label: withCeiling(cur, fmtDurationMs(cur)) }].sort(
      (a, b) => a.value - b.value,
    )
  }
  return opts
}

async function toggleThrottle(row: CrawlSource): Promise<void> {
  throttleBusy.value = row.source
  throttleError.value = ''
  try {
    await clusterApi.updateCrawlSource(row.source, { enabled: !row.enabled })
    await loadThrottleRows()
    emit('refresh')
  } catch (e) {
    throttleError.value = e instanceof Error ? e.message : String(e)
  } finally {
    throttleBusy.value = ''
  }
}

async function clearThrottleCooldown(row: CrawlSource): Promise<void> {
  throttleBusy.value = row.source
  throttleError.value = ''
  try {
    await clusterApi.clearSourceCooldown(row.source)
    await loadThrottleRows()
    emit('refresh')
  } catch (e) {
    throttleError.value = e instanceof Error ? e.message : String(e)
  } finally {
    throttleBusy.value = ''
  }
}

async function resumeThrottleSource(row: CrawlSource): Promise<void> {
  throttleBusy.value = row.source
  throttleError.value = ''
  try {
    await clusterApi.resumeCrawlSource(row.source)
    await loadThrottleRows()
    emit('refresh')
  } catch (e) {
    throttleError.value = e instanceof Error ? e.message : String(e)
  } finally {
    throttleBusy.value = ''
  }
}

async function setThrottleRate(row: CrawlSource, event: Event): Promise<void> {
  const value = Number((event.target as HTMLSelectElement).value)
  throttleBusy.value = row.source
  throttleError.value = ''
  try {
    await clusterApi.updateCrawlSource(row.source, { rate_ms: value })
    await loadThrottleRows()
    emit('refresh')
  } catch (e) {
    const message = e instanceof Error ? e.message : String(e)
    await loadThrottleRows()
    throttleError.value = message
  } finally {
    throttleBusy.value = ''
  }
}

// Lanes
const laneRows = computed(() => {
  const list: SchedulerLaneMetric[] = props.metrics?.by_lane ? [...props.metrics.by_lane] : []
  const byName = new Map(list.map((x) => [x.lane, x]))
  for (const k of CANONICAL_LANES) {
    if (!byName.has(k)) {
      byName.set(k, {
        lane: k,
        done: 0,
        dead: 0,
        leased: 0,
        pending: 0,
        deferred: 0,
        oldest_minutes: 0,
        avg_duration_ms: 0,
        total_duration_ms: 0,
      })
    }
  }
  const merged = Array.from(byName.values()).sort(
    (a, b) => laneMeta(a.lane).order - laneMeta(b.lane).order,
  )
  const totalDone = merged.reduce((s, r) => s + r.done, 0)
  const maxDone = Math.max(1, ...merged.map((r) => r.done))
  return merged.map((r) => ({
    ...r,
    meta: laneMeta(r.lane),
    barPct: r.done > 0 ? Math.max(4, Math.round((r.done / maxDone) * 100)) : 0,
    share: totalDone > 0 ? ((r.done / totalDone) * 100).toFixed(1) : '0.0',
  }))
})

// Site rows
const siteRows = computed(() => {
  const bySourceMap = new Map<string, SchedulerSourceMetric>()
  for (const row of props.metrics?.by_source || []) bySourceMap.set(row.source, row)

  const liveBySource = new Map<
    string,
    Map<string, { depth: number; deferred: number; oldest: number }>
  >()
  for (const l of props.tasks?.lanes || []) {
    let m = liveBySource.get(l.source)
    if (!m) {
      m = new Map()
      liveBySource.set(l.source, m)
    }
    m.set(l.lane, { depth: l.depth || 0, deferred: l.deferred || 0, oldest: l.oldest_minutes || 0 })
    if (!bySourceMap.has(l.source)) {
      bySourceMap.set(l.source, {
        source: l.source,
        done: 0,
        dead: 0,
        leased: 0,
        pending: 0,
        deferred: 0,
        oldest_minutes: 0,
        avg_duration_ms: 0,
        lanes: {},
      })
    }
  }
  for (const s of props.sources || []) {
    if (!bySourceMap.has(s.source)) {
      bySourceMap.set(s.source, {
        source: s.source,
        done: 0,
        dead: 0,
        leased: 0,
        pending: 0,
        deferred: 0,
        oldest_minutes: 0,
        avg_duration_ms: 0,
        lanes: {},
      })
    }
  }

  const rows = Array.from(bySourceMap.values()).map((r) => {
    const liveSrc = liveBySource.get(r.source)
    const lanes: Record<string, SchedulerSourceLaneMetric> = { ...r.lanes }
    let pending = r.pending
    let deferred = r.deferred
    let oldest = r.oldest_minutes
    if (liveSrc) {
      pending = 0
      deferred = 0
      oldest = 0
      for (const [laneKey, lv] of liveSrc.entries()) {
        const prev = lanes[laneKey] || {
          done: 0,
          dead: 0,
          leased: 0,
          pending: 0,
          deferred: 0,
          oldest_minutes: 0,
        }
        lanes[laneKey] = {
          ...prev,
          pending: lv.depth,
          deferred: lv.deferred,
          oldest_minutes: lv.oldest,
        }
        pending += lv.depth
        deferred += lv.deferred
        if (lv.oldest > oldest) oldest = lv.oldest
      }
    }
    const finished = r.done + r.dead
    const successRate = finished > 0 ? ((r.done / finished) * 100).toFixed(1) : null
    const segments = CANONICAL_LANES.map((lane) => ({
      lane,
      label: laneMeta(lane).label,
      color: laneMeta(lane).color,
      done: lanes[lane]?.done || 0,
    })).filter((s) => s.done > 0)
    return {
      ...r,
      displayName: sourceDisplayName(r.source),
      pending,
      deferred,
      oldest_minutes: oldest,
      lanes,
      successRate,
      segments,
    }
  })

  rows.sort((a, b) => {
    if (siteViewMode.value === 'heatmap') {
      const qa = a.pending + a.deferred + a.leased
      const qb = b.pending + b.deferred + b.leased
      if (qb !== qa) return qb - qa
    }
    return b.done + b.dead - (a.done + a.dead) || a.source.localeCompare(b.source)
  })
  return rows
})

const maxSourceDone = computed(() => Math.max(1, ...siteRows.value.map((r) => r.done)))
const maxHeatDepth = computed(() => {
  let m = 1
  for (const r of siteRows.value) {
    for (const lane of CANONICAL_LANES) {
      const cell = r.lanes[lane]
      if (cell) m = Math.max(m, cell.pending + cell.deferred)
    }
  }
  return m
})

function heatCellStyle(cell?: SchedulerSourceLaneMetric): Record<string, string> {
  if (!cell) return {}
  const total = (cell.pending || 0) + (cell.deferred || 0)
  if (total <= 0) return {}
  const alpha = (0.1 + Math.min(1, total / maxHeatDepth.value) * 0.28).toFixed(2)
  if ((cell.oldest_minutes || 0) >= 30) return { background: `rgba(244, 63, 94, ${alpha})` }
  if (cell.pending > 0) return { background: `rgba(249, 115, 22, ${alpha})` }
  return { background: `rgba(245, 158, 11, ${alpha})` }
}
</script>

<template>
  <div class="site-panel">
    <div class="site-topbar">
      <IosSegmented v-model="siteViewMode" :options="MODE_OPTIONS" size="sm" aria-label="站点视图" />
      <div class="site-actions">
        <button type="button" class="chip mini-btn" @click="openThrottle">站点调速</button>
        <button
          type="button"
          class="chip mini-btn adaptive-chip"
          :class="adaptiveChipClass"
          @click="openAdaptive"
        >
          {{ adaptiveChip }}
        </button>
      </div>
    </div>

    <div class="site-grid">
      <!-- Site Ranking or Heatmap -->
      <div class="sub-box">
        <div class="sub-title">
          {{ siteViewMode === 'ranking' ? '站点执行排行' : '实时队列热力（待领 / 退避 / 最老等待）' }}
        </div>

        <div v-if="!siteRows.length" class="faint empty-inline">暂无站点任务数据</div>

        <div v-else-if="siteViewMode === 'ranking'" class="rank-list">
          <div v-for="row in siteRows" :key="row.source || '__none__'" class="rank-row">
            <div class="rank-name">
              <strong>{{ row.displayName }}</strong>
              <span v-if="row.source" class="mono faint">{{ row.source }}</span>
            </div>
            <div class="rank-bar-track">
              <div
                v-for="seg in row.segments"
                :key="seg.lane"
                class="rank-bar-seg"
                :style="{
                  width: `${Math.max(2, (seg.done / maxSourceDone) * 100)}%`,
                  background: seg.color,
                }"
                :title="`${seg.label}: ${seg.done}`"
              />
            </div>
            <div class="rank-stats mono">
              <span><b>{{ row.done.toLocaleString('zh-CN') }}</b> 次</span>
              <span class="faint">{{ row.successRate != null ? `${row.successRate}%` : '—' }}</span>
              <span class="faint">{{ fmtDurationMs(row.avg_duration_ms) }}</span>
            </div>
          </div>
        </div>

        <div v-else class="table-wrap">
          <table class="table mono">
            <thead>
              <tr>
                <th>站点</th>
                <th v-for="lane in CANONICAL_LANES" :key="lane">{{ laneMeta(lane).label }}</th>
                <th class="text-right">待领</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="row in siteRows" :key="row.source || '__none__'">
                <td>{{ row.displayName }}</td>
                <td
                  v-for="lane in CANONICAL_LANES"
                  :key="lane"
                  class="heat-cell"
                  :style="heatCellStyle(row.lanes[lane])"
                >
                  <template
                    v-if="
                      row.lanes[lane] &&
                      (row.lanes[lane].pending > 0 || row.lanes[lane].deferred > 0)
                    "
                  >
                    <b>{{ row.lanes[lane].pending }}</b>
                    <span v-if="row.lanes[lane].deferred > 0" class="text-gold">
                      +{{ row.lanes[lane].deferred }}
                    </span>
                    <span
                      v-if="row.lanes[lane].oldest_minutes > 0"
                      class="faint heat-age"
                      :class="{ 'text-red': row.lanes[lane].oldest_minutes >= 30 }"
                    >
                      {{ row.lanes[lane].oldest_minutes }}m
                    </span>
                  </template>
                  <span v-else class="faint">—</span>
                </td>
                <td class="text-right">
                  <b>{{ row.pending }}</b>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>

      <!-- Lane Distribution -->
      <div class="sub-box">
        <div class="sub-title">车道执行分布</div>
        <div class="lane-list">
          <div v-for="row in laneRows" :key="row.lane" class="lane-row">
            <div class="lane-top">
              <span class="lane-name">
                <i class="lane-dot" :style="{ background: row.meta.color }" />
                {{ row.meta.label }}
              </span>
              <span class="mono lane-meta">
                <b>{{ row.done.toLocaleString('zh-CN') }}</b>
                <span class="faint"> ({{ row.share }}%) · {{ fmtDurationMs(row.avg_duration_ms) }}</span>
              </span>
            </div>
            <div class="lane-track">
              <div
                class="lane-fill"
                :style="{ width: `${row.barPct}%`, background: row.meta.color }"
              />
            </div>
            <div
              v-if="row.leased > 0 || row.pending > 0 || row.dead > 0"
              class="lane-badges mono"
            >
              <span v-if="row.leased > 0" class="pill blue">执行 {{ row.leased }}</span>
              <span v-if="row.pending > 0" class="pill gold">待领 {{ row.pending }}</span>
              <span v-if="row.dead > 0" class="pill red">死信 {{ row.dead }}</span>
            </div>
          </div>
        </div>
      </div>
    </div>

    <!-- Throttle Modal -->
    <BaseModal
      :open="throttleOpen"
      max-width="640px"
      aria-label="站点调速"
      @close="throttleOpen = false"
    >
      <div class="section-title">
        <span>站点调速</span>
        <button type="button" class="chip mini-btn right-auto" @click="throttleOpen = false">
          关闭
        </button>
      </div>
      <p class="faint modal-note">
        暂停将停止新建与租出该站点任务；不可爬取会自动暂停，恢复采集后重新进入调度；清除冷却立即恢复请求。
        下拉框设置的是基准间隔；自适应自动模式会从基准向 ceiling
        调整（间隔越小越快），因此带有「→ 自适应」标记。
      </p>
      <div v-if="throttleError" class="pill red" style="margin-bottom: 10px">{{ throttleError }}</div>
      <div v-if="throttleLoading && !throttleRows.length" class="faint">加载中…</div>
      <div v-else class="throttle-list">
        <div v-for="row in throttleRows" :key="row.source" class="throttle-row">
          <div>
            <div class="throttle-name">
              <strong>{{ row.name }}</strong>
              <span class="mono faint">{{ row.source }}</span>
            </div>
            <div class="throttle-meta">
              <span class="pill" :class="throttleState(row).cls">{{ throttleState(row).label }}</span>
              <span class="pill" :class="adaptiveState(row).cls">{{ adaptiveState(row).label }}</span>
              <span class="faint mono">待领 {{ pendingFor(row.source) }}</span>
            </div>
          </div>
          <div class="btn-row">
            <select
              class="rate-select mono"
              :value="String(row.rate_ms || 0)"
              :disabled="throttleBusy === row.source"
              title="站点基准间隔；自适应自动模式会在此基础上向 ceiling 加速"
              @change="setThrottleRate(row, $event)"
            >
              <option v-for="opt in rateOptions(row)" :key="opt.value" :value="String(opt.value)">
                {{ opt.label }}
              </option>
            </select>
            <button
              type="button"
              class="chip mini-btn"
              :disabled="throttleBusy === row.source"
              @click="toggleThrottle(row)"
            >
              {{ row.enabled ? '暂停' : '启用' }}
            </button>
            <button
              type="button"
              class="chip mini-btn"
              :disabled="throttleBusy === row.source || !row.cooldown_active"
              @click="clearThrottleCooldown(row)"
            >
              清冷却
            </button>
            <button
              v-if="row.health === 'broken'"
              type="button"
              class="chip mini-btn"
              :disabled="throttleBusy === row.source"
              @click="resumeThrottleSource(row)"
            >
              恢复采集
            </button>
          </div>
        </div>
      </div>
    </BaseModal>

    <AdaptiveModal
      :open="adaptiveOpen"
      :is-leader="props.isLeader"
      @close="adaptiveOpen = false"
      @saved="loadAdaptive"
    />
  </div>
</template>

<style scoped>
.site-panel {
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.site-topbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.site-actions {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-left: auto;
}
.site-grid {
  display: grid;
  grid-template-columns: minmax(340px, 1.35fr) minmax(280px, 1fr);
  gap: 14px;
}
@media (max-width: 920px) {
  .site-grid {
    grid-template-columns: 1fr;
  }
}
.sub-box {
  padding: 16px;
  border-radius: var(--radius-md);
  background: var(--surface-2);
  border: 1px solid var(--line);
}
.sub-title {
  font-size: 13px;
  font-weight: 600;
  color: var(--text);
  margin-bottom: 12px;
}
.rank-list,
.lane-list {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.rank-row {
  display: grid;
  grid-template-columns: 112px minmax(100px, 1fr) auto;
  align-items: center;
  gap: 10px;
}
@media (max-width: 640px) {
  .rank-row {
    grid-template-columns: 1fr;
    gap: 5px;
  }
}
.rank-name {
  display: flex;
  flex-direction: column;
  font-size: 13px;
}
.rank-name .faint {
  font-size: 11px;
}
.rank-bar-track,
.lane-track {
  height: 8px;
  border-radius: var(--radius-pill);
  background: var(--line);
  display: flex;
  gap: 2px;
  overflow: hidden;
}
.rank-bar-seg,
.lane-fill {
  height: 100%;
  border-radius: var(--radius-pill);
  transition: width 420ms var(--spring-fluid);
}
.rank-stats {
  display: flex;
  gap: 10px;
  font-size: 12px;
  color: var(--muted);
}
.rank-stats b {
  color: var(--text);
}
.heat-cell {
  border-radius: 6px;
  white-space: nowrap;
}
.heat-age {
  margin-left: 4px;
  font-size: 11px;
}
.lane-row {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.lane-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 12.5px;
}
.lane-name {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  font-weight: 500;
}
.lane-dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
}
.lane-meta {
  font-size: 12px;
}
.lane-badges {
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
}
.mini-btn {
  height: 28px;
  padding: 0 11px;
  font-size: 12px;
}
.right-auto {
  margin-left: auto;
}
.modal-note {
  margin: -6px 0 14px;
  font-size: 12.5px;
}
.throttle-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.throttle-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  padding: 12px 14px;
  border-radius: var(--radius-md);
  background: var(--surface-2);
  border: 1px solid var(--line);
}
.throttle-name {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13.5px;
}
.throttle-meta {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: 5px;
  font-size: 12px;
}
.rate-select {
  height: 28px;
  padding: 0 9px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface);
  font-size: 12px;
}
.empty-inline {
  font-size: 12.5px;
  padding: 16px 0;
}
</style>
