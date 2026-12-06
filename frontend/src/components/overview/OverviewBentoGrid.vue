<script setup lang="ts">
import { computed, defineAsyncComponent, onUnmounted, shallowRef } from 'vue'
import type { ChartConfiguration } from 'chart.js'
import IosDropdown, { type DropdownOption } from '@/components/common/IosDropdown.vue'
import CrawlerGlobeStage, { type GlobeFocusState } from '@/components/overview/CrawlerGlobeStage.vue'
import { useAnimatedNumber } from '@/composables/useAnimatedNumber'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import { fmtDurationMs, GAME_DOT_COLORS } from '@/utils/format'
import type {
  CrawlSource,
  DetailProgressItem,
  HostNode,
  OverviewResponse,
  SchedulerMetricsResponse,
  SchedulerWindow,
  WorkerNode,
} from '@/types/api'

const props = defineProps<{
  ov: OverviewResponse | null
  metrics: SchedulerMetricsResponse | null
  loading?: boolean
  window: SchedulerWindow
  selectedSource: string
  nodes: WorkerNode[]
  hosts: HostNode[]
  sources: CrawlSource[]
  detailProgress: DetailProgressItem[]
}>()

const emit = defineEmits<{
  'update:window': [value: SchedulerWindow]
  'update:selectedSource': [value: string]
  openCatalog: []
  refresh: []
}>()

const app = useAppStore()
const mappings = useMappingsStore()

const ChartCanvas = defineAsyncComponent(
  () => import('@/components/common/ChartCanvas.vue'),
)

const palette = computed(() =>
  app.theme === 'dark'
    ? {
        text: '#a6998e',
        grid: 'rgba(255, 240, 224, 0.08)',
        brand: '#ff6b4a',
        brandFill: 'rgba(255, 107, 74, 0.14)',
        jade: '#34d399',
        jadeFill: 'rgba(52, 211, 153, 0.16)',
        danger: '#fb7185',
      }
    : {
        text: '#6c6159',
        grid: 'rgba(68, 52, 40, 0.08)',
        brand: '#e14938',
        brandFill: 'rgba(225, 73, 56, 0.12)',
        jade: '#0f8a5f',
        jadeFill: 'rgba(15, 138, 95, 0.12)',
        danger: '#e11d48',
      },
)

const globeFocus = shallowRef<GlobeFocusState | null>(null)
const bentoPulsing = shallowRef(false)
let pulseTimer: number | null = null

function onGlobeFocusChange(focus: GlobeFocusState | null): void {
  globeFocus.value = focus
  bentoPulsing.value = true
  if (pulseTimer !== null) window.clearTimeout(pulseTimer)
  pulseTimer = window.setTimeout(() => {
    bentoPulsing.value = false
    pulseTimer = null
  }, 360)
}

onUnmounted(() => {
  if (pulseTimer !== null) window.clearTimeout(pulseTimer)
})

const SOURCE_COLORS: Record<string, string> = {
  'demo-market': '#10b981',
  'demo-exchange': '#f59e0b',
}
const FALLBACK_COLORS = ['#e11d48', '#10b981', '#f59e0b', '#f97316', '#ec4899', '#84cc16']

const WINDOW_OPTIONS: DropdownOption<SchedulerWindow>[] = [
  { value: '1h', label: '近 1 小时' },
  { value: '6h', label: '近 6 小时' },
  { value: '24h', label: '近 24 小时' },
  { value: '7d', label: '近 7 天' },
  { value: '30d', label: '近 30 天' },
]

function sourceColor(code: string, idx = 0): string {
  return SOURCE_COLORS[code] || FALLBACK_COLORS[idx % FALLBACK_COLORS.length]
}

function fmtCompact(val: number): string {
  if (val >= 100_000) return `${(val / 10_000).toFixed(1)}W`
  if (val >= 10_000) return `${(val / 1000).toFixed(1)}K`
  if (val >= 1000) return `${(val / 1000).toFixed(2)}K`
  return Math.round(val).toLocaleString('zh-CN')
}

const sourceOptions = computed<DropdownOption<string>[]>(() => {
  const counts = new Map<string, number>()
  for (const row of props.ov?.stats?.by_source || []) {
    counts.set(row.source, row.count)
  }
  const codes = Array.from(
    new Set([
      ...(props.sources || []).map((s) => s.source),
      ...(props.ov?.stats?.by_source || []).map((s) => s.source),
    ]),
  )
  const total = props.ov?.stats?.total || 0
  return [
    { value: '', label: '全部来源', meta: total ? fmtCompact(total) : undefined },
    ...codes.map((code, idx) => ({
      value: code,
      label: mappings.sourceName(code),
      dotColor: sourceColor(code, idx),
      meta: counts.has(code) ? fmtCompact(counts.get(code)!) : undefined,
    })),
  ]
})

// Hero KPI & Quorum
const scopedTotalRaw = computed(() => {
  const src = props.selectedSource
  if (!src) return Number(props.ov?.stats?.total || 0)
  const hit = (props.ov?.stats?.by_source || []).find((s) => s.source === src)
  return Number(hit?.count || 0)
})
const animHeroTotal = useAnimatedNumber(() => scopedTotalRaw.value, 460)

const onlineNodesCount = computed(
  () =>
    props.nodes.filter(
      (n) => n.status === 'online' || n.status === 'sleeping' || n.status === 'updating',
    ).length + 1,
)
const totalNodesCount = computed(() => props.nodes.length + 1)

const quorumHealthy = computed(() => {
  const voters = (props.ov?.storage?.nodes || []).filter((n) => n.suffrage === 'voter')
  if (!voters.length) return true
  const onlineVoters =
    props.nodes.filter(
      (n) =>
        (n.status === 'online' || n.status === 'sleeping' || n.status === 'updating') &&
        n.rqlite_suffrage === 'voter',
    ).length + 1
  return onlineVoters >= Math.floor(voters.length / 2) + 1
})

// Promoted Proxy Summary Strip (shown right at the top of Overview)
const proxySummary = computed(() => {
  const p = props.ov?.proxy
  if (!p || (!p.configured && !p.enabled && !(p.leases || []).length && p.surplus == null)) {
    return null
  }
  const estDays = p.est_days ?? null
  return {
    enabled: Boolean(p.enabled),
    surplusText: p.surplus == null ? '—' : `${Number(p.surplus).toLocaleString('zh-CN')} IP`,
    estDaysText: estDays == null ? '' : `约 ${Number(estDays).toFixed(1)} 天`,
    estLevel: estDays == null ? 'ok' : estDays < 1 ? 'danger' : estDays < 3 ? 'warn' : 'ok',
    activeLeases: p.active_leases ?? (p.leases || []).length,
    hitRatePct: Math.round((p.hit_rate ?? 0) * 100),
    extractions1h: p.extractions_1h ?? 0,
    extractions24h: p.extractions_24h ?? 0,
    failures: p.failures ?? 0,
    surplusAgeText: fmtSurplusAge(p.surplus_updated_at),
  }
})

// Surplus is a point-in-time provider snapshot; flag it when the report is old.
function fmtSurplusAge(raw?: string | null): string {
  if (!raw) return ''
  const iso = /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/.test(raw) ? raw.replace(' ', 'T') + 'Z' : raw
  const ts = Date.parse(iso)
  if (!Number.isFinite(ts)) return ''
  const mins = Math.max(0, Math.round((Date.now() - ts) / 60_000))
  if (mins < 2) return '刚刚更新'
  if (mins < 60) return `${mins} 分钟前更新`
  const hours = Math.round(mins / 60)
  if (hours < 24) return `${hours} 小时前更新`
  return `${Math.round(hours / 24)} 天前更新`
}

// Card 1: Throughput & Bucket Capsules (Godly "Targets" Card)
const liveTotals = computed(() => {
  const src = props.selectedSource
  if (src && props.metrics) {
    const row = props.metrics.by_source.find((s) => s.source === src)
    const done = row?.done ?? 0
    const dead = row?.dead ?? 0
    const finished = done + dead
    return {
      done,
      dead,
      leased: row?.leased ?? 0,
      pending: row?.pending ?? 0,
      avgDurationMs: row?.avg_duration_ms ?? 0,
      throughputPerMin: props.metrics.totals.throughput_per_min,
      errorRate: finished > 0 ? Number(((dead / finished) * 100).toFixed(1)) : 0,
    }
  }
  const t = props.metrics?.totals
  return {
    done: t?.done ?? 0,
    dead: t?.dead ?? 0,
    leased: t?.leased ?? props.ov?.tasks?.summary?.leased ?? 0,
    pending: t?.pending ?? props.ov?.tasks?.summary?.pending ?? 0,
    avgDurationMs: t?.avg_duration_ms ?? 0,
    throughputPerMin: t?.throughput_per_min ?? 0,
    errorRate: t?.error_rate ?? 0,
  }
})

const animDone = useAnimatedNumber(() => liveTotals.value.done, 420)

function lineChartOptions(): ChartConfiguration<'line'>['options'] {
  const p = palette.value
  return {
    responsive: true,
    maintainAspectRatio: false,
    animation: false,
    interaction: { mode: 'index', intersect: false },
    plugins: {
      legend: { display: false },
      tooltip: { displayColors: false },
    },
    scales: {
      x: {
        grid: { display: false },
        border: { display: false },
        ticks: {
          color: p.text,
          font: { size: 10 },
          maxTicksLimit: 5,
          maxRotation: 0,
          autoSkip: true,
        },
      },
      y: {
        display: true,
        beginAtZero: true,
        grace: '10%',
        border: { display: false },
        grid: { color: p.grid, drawTicks: false },
        ticks: {
          color: p.text,
          font: { size: 10 },
          maxTicksLimit: 4,
          precision: 0,
          padding: 4,
        },
      },
    },
  }
}

const throughputChartConfig = computed<ChartConfiguration<'line'>>(() => {
  const timeline = props.metrics?.timeline || []
  const p = palette.value
  return {
    type: 'line',
    data: {
      labels: timeline.map((b) => b.label),
      datasets: [
        {
          label: '完成',
          data: timeline.map((b) => b.done),
          borderColor: p.brand,
          backgroundColor: p.brandFill,
          fill: true,
          tension: 0,
          pointRadius: 0,
          pointHitRadius: 12,
          borderWidth: 2,
        },
        {
          label: '死信',
          data: timeline.map((b) => b.dead),
          borderColor: p.danger,
          backgroundColor: 'transparent',
          fill: false,
          tension: 0,
          pointRadius: 0,
          pointHitRadius: 12,
          borderWidth: 1.5,
          borderDash: [4, 4],
        },
      ],
    },
    options: lineChartOptions(),
  }
})

// Card 2: window-scoped new-account trend (shares buckets with Card 1)
const WINDOW_LABELS: Record<SchedulerWindow, string> = {
  '1h': '1 小时',
  '6h': '6 小时',
  '24h': '24 小时',
  '7d': '7 天',
  '30d': '30 天',
}
const windowLabel = computed(() => WINDOW_LABELS[props.window] || '1 小时')

// Hero "today" stays on the daily catalog trend; only the card follows the window.
const todayNew = computed(() => {
  const src = props.selectedSource
  const bySrc = props.ov?.trend_by_source || {}
  const counts =
    src && bySrc[src]
      ? Object.entries(bySrc[src])
          .sort((a, b) => a[0].localeCompare(b[0]))
          .map(([, count]) => count)
      : (props.ov?.trend || []).map((d) => d.count)
  return counts.length ? counts[counts.length - 1] : 0
})
const animTodayNew = useAnimatedNumber(() => todayNew.value, 420)

const newAccountsSeries = computed(() => {
  const src = props.selectedSource
  return (props.metrics?.new_accounts || []).map((bucket) => ({
    label: bucket.label,
    count: src ? (bucket.by_source?.[src] ?? 0) : bucket.count,
  }))
})

const newAccountsSummary = computed(() => {
  const series = newAccountsSeries.value
  const total = series.reduce((sum, item) => sum + item.count, 0)
  const peak = series.reduce((max, item) => Math.max(max, item.count), 0)
  const last = series.length ? series[series.length - 1] : null
  return {
    total,
    peak,
    lastLabel: last?.label ?? '',
    lastCount: last?.count ?? 0,
  }
})
const animNewAccountsTotal = useAnimatedNumber(() => newAccountsSummary.value.total, 420)

const newAccountsChartConfig = computed<ChartConfiguration<'line'>>(() => {
  const p = palette.value
  return {
    type: 'line',
    data: {
      labels: newAccountsSeries.value.map((item) => item.label),
      datasets: [
        {
          label: '新增',
          data: newAccountsSeries.value.map((item) => item.count),
          borderColor: p.jade,
          backgroundColor: p.jadeFill,
          fill: true,
          tension: 0,
          pointRadius: 0,
          pointHitRadius: 12,
          borderWidth: 2,
        },
      ],
    },
    options: lineChartOptions(),
  }
})

// Card 3: Coverage / Slot Load Gauge (Godly "Gross margin" Liquid Glass Thumb Card)
const gaugeMode = shallowRef<'coverage' | 'slots'>('coverage')

const gaugeData = computed(() => {
  if (gaugeMode.value === 'slots') {
    let active = 0
    let cap = 0
    for (const n of props.nodes) {
      if (n.status !== 'offline') {
        active += Math.max(0, Number(n.active_tasks || 0))
        cap += Math.max(0, Number(n.capacity || 0))
      }
    }
    const pct = cap > 0 ? Math.min(100, Math.round((active / cap) * 100)) : 0
    return {
      pct,
      subtitle: `在途槽位 ${active} / ${cap} · ${onlineNodesCount.value - 1} 执行节点在线`,
      reversed: true,
      leftLabel: '空闲 0%',
      rightLabel: '满载 100%',
    }
  }
  const src = props.selectedSource
  let active = 0
  let done = 0
  let missing = 0
  for (const r of props.detailProgress || []) {
    if (src && r.source !== src) continue
    active += r.active_total
    done += r.detail_done
    missing += r.detail_missing
  }
  const pct = active > 0 ? Math.round((done / active) * 100) : 100
  return {
    pct,
    subtitle: `已解析 ${done.toLocaleString('zh-CN')} / 在售 ${active.toLocaleString('zh-CN')} · 待抓 ${missing.toLocaleString('zh-CN')}`,
    reversed: false,
    leftLabel: '0%',
    rightLabel: '100% 覆盖',
  }
})
const animGaugePct = useAnimatedNumber(() => gaugeData.value.pct, 420)

// Card 4: Orders by Region / City Style Dot-Matrix Waffle Grid (Godly Card 4)
const matrixCards = computed(() => {
  const src = props.selectedSource
  if (src) {
    // Source selected -> show top 3 games in this source (just like UK -> London/Manchester/Birmingham)
    const perGame = new Map<string, number>()
    for (const row of props.ov?.stats?.by_game || []) {
      if (row.source !== src) continue
      const g = mappings.gameName(row.source, row.game_id)
      perGame.set(g, (perGame.get(g) || 0) + row.count)
    }
    const entries = Array.from(perGame.entries()).sort((a, b) => b[1] - a[1])
    const total = Math.max(1, entries.reduce((s, x) => s + x[1], 0))
    return {
      title: `游戏分布 · ${mappings.sourceName(src)}`,
      isGame: true,
      items: entries.slice(0, 3).map(([name, count], idx) => {
        const share = count / total
        return {
          key: name,
          label: name,
          count,
          pct: Math.round(share * 100),
          litDots: Math.max(1, Math.round(share * 20)),
          color: GAME_DOT_COLORS[name] || FALLBACK_COLORS[idx % FALLBACK_COLORS.length],
        }
      }),
    }
  }

  // All sources -> show top 3 sources
  const list = (props.ov?.stats?.by_source || []).slice().sort((a, b) => b.count - a.count)
  const total = Math.max(1, list.reduce((s, x) => s + x.count, 0))
  return {
    title: '来源分布',
    isGame: false,
    items: list.slice(0, 3).map((s, idx) => {
      const share = s.count / total
      return {
        key: s.source,
        label: mappings.sourceName(s.source),
        count: s.count,
        pct: Math.round(share * 100),
        litDots: Math.max(1, Math.round(share * 20)),
        color: sourceColor(s.source, idx),
      }
    }),
  }
})

function onMatrixClick(key: string, isGame: boolean): void {
  if (isGame) {
    app.goToBargains(key)
  } else {
    emit('update:selectedSource', props.selectedSource === key ? '' : key)
  }
}
</script>

<template>
  <div class="bento-shell">
    <!-- Godly-657 Filter & Hero Stage -->
    <div class="hero-stage">
      <div class="hero-controls">
        <div class="filter-pills">
          <IosDropdown
            :model-value="props.window"
            :options="WINDOW_OPTIONS"
            icon="clock"
            @update:model-value="emit('update:window', $event)"
          />
          <IosDropdown
            :model-value="props.selectedSource"
            :options="sourceOptions"
            icon="globe"
            @update:model-value="emit('update:selectedSource', $event)"
          />
          <button
            v-if="props.selectedSource"
            type="button"
            class="reset-pill"
            @click="emit('update:selectedSource', '')"
          >
            全部来源 ✕
          </button>
        </div>

        <div class="hero-right-actions">
          <button type="button" class="chip" @click="emit('openCatalog')">
            来源目录<span v-if="props.sources.length" class="mono faint"> · {{ props.sources.length }}</span>
          </button>
          <button type="button" class="chip" :disabled="props.loading" @click="emit('refresh')">
            {{ props.loading ? '刷新中…' : '刷新' }}
          </button>
          <button type="button" class="btn-primary" @click="app.goToBargains()">
            捡漏榜 ↗
          </button>
        </div>
      </div>

      <!-- Promoted Proxy Pool Telemetry Strip -->
      <div v-if="proxySummary" class="proxy-top-strip mono">
        <span
          class="proxy-strip-item"
          :title="proxySummary.surplusAgeText ? `供应商余量快照 · ${proxySummary.surplusAgeText}` : '供应商余量快照'"
        >
          <i class="strip-dot" :class="proxySummary.enabled ? 'on' : 'off'" />
          <span class="faint">代理池</span>
          <b :class="proxySummary.estLevel === 'danger' ? 'text-red' : 'text-cyan'">
            {{ proxySummary.surplusText }}
          </b>
          <span v-if="proxySummary.estDaysText" class="faint">({{ proxySummary.estDaysText }})</span>
          <span v-if="proxySummary.surplusAgeText" class="strip-age">{{ proxySummary.surplusAgeText }}</span>
        </span>
        <span class="strip-div" />
        <span class="proxy-strip-item" title="租约请求命中本地缓存的比例（host 进程内累计）">
          <span class="faint">缓存复用</span>
          <b class="text-jade">{{ proxySummary.hitRatePct }}%</b>
        </span>
        <span class="strip-div" />
        <span class="proxy-strip-item" title="当前未过期的代理租约（实时）">
          <span class="faint">活跃租约</span>
          <b>{{ proxySummary.activeLeases }}</b>
        </span>
        <span class="strip-div" />
        <span class="proxy-strip-item" title="最近 1 小时消耗的供应商 IP，持久化统计">
          <span class="faint">1h 取 IP</span>
          <b>{{ proxySummary.extractions1h.toLocaleString('zh-CN') }}</b>
        </span>
        <span class="strip-div" />
        <span class="proxy-strip-item" title="最近 24 小时消耗的供应商 IP，持久化统计">
          <span class="faint">24h 取 IP</span>
          <b>{{ proxySummary.extractions24h.toLocaleString('zh-CN') }}</b>
        </span>
        <span class="strip-div" />
        <span class="proxy-strip-item" title="最近 24 小时失败的取 IP 尝试，持久化统计">
          <span class="faint">24h 失败</span>
          <b :class="{ 'text-red': proxySummary.failures > 0 }">{{ proxySummary.failures }}</b>
        </span>
      </div>

      <div class="hero-globe-wrap">
        <div class="hero-kpi-overlay" :class="{ compact: Boolean(globeFocus) }">
          <div class="hero-big-num tnum">
            {{ animHeroTotal.toLocaleString('zh-CN') }}
          </div>
          <div class="hero-caption">
            <span>{{ props.selectedSource ? `${mappings.sourceName(props.selectedSource)} 在售账号` : '全平台在售账号' }}</span>
            <span class="dot-sep">·</span>
            <span class="text-jade tnum">今日 +{{ animTodayNew.toLocaleString('zh-CN') }}</span>
            <span class="dot-sep">·</span>
            <span class="tnum">{{ onlineNodesCount }}/{{ totalNodesCount }} 节点</span>
            <span v-if="!quorumHealthy" class="pill red">Quorum 降级</span>
          </div>
        </div>

        <CrawlerGlobeStage
          :ov="props.ov"
          :nodes="props.nodes"
          :hosts="props.hosts"
          :sources="props.sources"
          :selected-source="props.selectedSource"
          @update:selected-source="emit('update:selectedSource', $event)"
          @focus-change="onGlobeFocusChange"
        />
      </div>
    </div>

    <!-- Iconic 2x2 Godly-657 Bento Cards with Synchronized Zoom Scale -->
    <div class="bento-grid" :class="{ 'is-zoomed': Boolean(globeFocus), 'is-pulsing': bentoPulsing }">
      <!-- Card 1: Throughput & Buckets -->
      <article class="card bento-card">
        <div class="bento-head">
          <div>
            <div class="bento-title">调度吞吐</div>
            <div class="bento-value tnum">{{ fmtCompact(animDone) }}</div>
            <div class="bento-sub tnum">
              {{ liveTotals.throughputPerMin }} 单/分 · 均耗 {{ fmtDurationMs(liveTotals.avgDurationMs) }}
            </div>
          </div>
          <div class="head-metrics">
            <div class="mini-metric">
              <span class="mini-val tnum">{{ liveTotals.leased }}</span>
              <span class="mini-lbl">执行中</span>
            </div>
            <div class="mini-metric">
              <span class="mini-val tnum">{{ liveTotals.pending.toLocaleString('zh-CN') }}</span>
              <span class="mini-lbl">待领队列</span>
            </div>
            <div class="mini-metric">
              <span class="mini-val tnum" :class="{ 'text-red': liveTotals.errorRate >= 5 }">
                {{ liveTotals.errorRate }}%
              </span>
              <span class="mini-lbl">死信率</span>
            </div>
          </div>
        </div>

        <div class="bento-chart">
          <ChartCanvas :config="throughputChartConfig" :height="96" />
        </div>
      </article>

      <!-- Card 2: Window-scoped New-Account Pulse -->
      <article class="card bento-card">
        <div class="bento-head">
          <div>
            <div class="bento-title">近 {{ windowLabel }}新增</div>
            <div class="bento-value tnum">+{{ animNewAccountsTotal.toLocaleString('zh-CN') }}</div>
            <div class="bento-sub tnum">
              <template v-if="newAccountsSummary.lastLabel">
                峰值 +{{ newAccountsSummary.peak.toLocaleString('zh-CN') }} ·
                最近 {{ newAccountsSummary.lastLabel }} +{{ newAccountsSummary.lastCount.toLocaleString('zh-CN') }}
              </template>
              <template v-else>暂无窗口内新增数据</template>
            </div>
          </div>
        </div>

        <div class="bento-chart">
          <ChartCanvas :config="newAccountsChartConfig" :height="96" />
        </div>
      </article>

      <!-- Card 3: Coverage & Slot Load Gauge (Liquid Glass Thumb) -->
      <article class="card bento-card">
        <div class="bento-top-row">
          <div class="bento-title">{{ gaugeMode === 'coverage' ? '详情覆盖率' : '集群槽位负载' }}</div>
          <div class="mode-pills">
            <button
              type="button"
              class="mode-pill"
              :class="{ active: gaugeMode === 'coverage' }"
              @click="gaugeMode = 'coverage'"
            >
              详情覆盖
            </button>
            <button
              type="button"
              class="mode-pill"
              :class="{ active: gaugeMode === 'slots' }"
              @click="gaugeMode = 'slots'"
            >
              槽位水位
            </button>
          </div>
        </div>

        <div class="bento-value tnum">{{ animGaugePct }}%</div>
        <div class="bento-sub tnum">{{ gaugeData.subtitle }}</div>

        <div class="spectrum-gauge">
          <div class="spectrum-track" :class="{ reversed: gaugeData.reversed }">
            <div
              class="spectrum-glass-thumb"
              :style="{ left: `${Math.max(5, Math.min(95, animGaugePct))}%` }"
            />
          </div>
          <div class="spectrum-ticks mono">
            <span>{{ gaugeData.leftLabel }}</span>
            <span>50%</span>
            <span>{{ gaugeData.rightLabel }}</span>
          </div>
        </div>
      </article>

      <!-- Card 4: Source / Game Waffle Matrix -->
      <article class="card bento-card">
        <div class="bento-top-row">
          <div class="bento-title">{{ matrixCards.title }}</div>
          <span class="bento-hint faint">{{ matrixCards.isGame ? '点击进捡漏榜' : '点击按来源聚焦' }}</span>
        </div>

        <div v-if="matrixCards.items.length" class="waffle-grid">
          <button
            v-for="item in matrixCards.items"
            :key="item.key"
            type="button"
            class="waffle-col"
            @click="onMatrixClick(item.key, matrixCards.isGame)"
          >
            <div class="waffle-num tnum">{{ fmtCompact(item.count) }}</div>
            <div class="waffle-name">{{ item.label }} · {{ item.pct }}%</div>
            <div class="waffle-dots" aria-hidden="true">
              <span
                v-for="n in 20"
                :key="n"
                class="waffle-dot"
                :class="{ lit: n <= item.litDots }"
                :style="n <= item.litDots ? { background: item.color } : undefined"
              />
            </div>
          </button>
        </div>
        <div v-else class="faint empty-inline">暂无分布数据</div>
      </article>
    </div>
  </div>
</template>

<style scoped>
.bento-shell {
  display: flex;
  flex-direction: column;
  gap: 18px;
  margin-bottom: 20px;
}

/* ---------- Hero Stage ---------- */
.hero-stage {
  display: flex;
  flex-direction: column;
  gap: 18px;
}
.hero-controls {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.filter-pills,
.hero-right-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.reset-pill {
  height: 32px;
  padding: 0 11px;
  border-radius: var(--radius-pill);
  border: none;
  background: var(--accent-soft);
  color: var(--accent);
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  transition: transform 140ms var(--spring-press), background-color 150ms var(--ease);
}
.reset-pill:active {
  transform: scale(0.95);
}

.hero-globe-wrap {
  position: relative;
  border-radius: var(--radius-xl);
}
.hero-kpi-overlay {
  position: absolute;
  top: 12px;
  left: 6px;
  z-index: 3;
  pointer-events: none;
  transform-origin: top left;
  transition: transform 420ms var(--spring-fluid), opacity 240ms var(--ease);
}
.hero-kpi-overlay.compact {
  transform: scale(0.88);
}
@media (max-width: 720px) {
  .hero-kpi-overlay {
    position: static;
    margin-bottom: 10px;
  }
  .hero-kpi-overlay.compact {
    transform: none;
  }
}
.hero-big-num {
  font-size: clamp(36px, 4.6vw, 50px);
  font-weight: 700;
  letter-spacing: -0.04em;
  line-height: 1.04;
  color: var(--text);
}
.hero-caption {
  display: flex;
  align-items: center;
  gap: 7px;
  flex-wrap: wrap;
  margin-top: 6px;
  font-size: 13px;
  color: var(--muted);
}
.dot-sep {
  opacity: 0.45;
}

/* ---------- Top Promoted Proxy Telemetry Strip ---------- */
.proxy-top-strip {
  display: flex;
  align-items: center;
  gap: 14px;
  flex-wrap: wrap;
  padding: 9px 16px;
  border-radius: var(--radius-pill);
  background: var(--surface);
  border: 1px solid var(--line);
  box-shadow: var(--shadow-sm);
  font-size: 12px;
  width: fit-content;
  max-width: 100%;
}
.proxy-strip-item {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  white-space: nowrap;
}
.proxy-strip-item b {
  font-weight: 600;
  color: var(--text);
}
.strip-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--faint);
}
.strip-dot.on {
  background: var(--green-fill);
}
.strip-div {
  width: 1px;
  height: 12px;
  background: var(--line-strong);
}
.strip-age {
  font-size: 10.5px;
  color: var(--faint);
}

/* ---------- 2x2 Bento Grid with Synchronized Globe Zoom Scale ---------- */
.bento-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 16px;
  transform-origin: top center;
  transition: transform 480ms var(--spring-fluid), margin-bottom 480ms var(--spring-fluid),
    opacity 280ms var(--ease);
}
.bento-grid.is-zoomed {
  transform: scale(0.9);
  margin-bottom: -36px;
}
.bento-grid.is-pulsing {
  transform: scale(0.87) translateY(10px);
}
.bento-grid.is-zoomed .bento-card {
  min-height: 174px;
  padding: 16px 18px;
}
@media (max-width: 820px) {
  .bento-grid {
    grid-template-columns: 1fr;
  }
}
.bento-card {
  position: relative;
  overflow: hidden;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  gap: 16px;
  min-height: 204px;
  padding: 20px 22px;
  border-radius: var(--radius);
  transition: transform 240ms var(--spring-snappy), box-shadow 240ms var(--ease),
    border-color 240ms var(--ease);
}
.bento-card:nth-child(1) {
  background-image: radial-gradient(280px 160px at 96% 4%, rgba(244, 63, 94, 0.08), transparent 70%);
}
.bento-card:nth-child(2) {
  background-image: radial-gradient(280px 160px at 96% 4%, rgba(16, 185, 129, 0.085), transparent 70%);
}
.bento-card:nth-child(3) {
  background-image: radial-gradient(280px 160px at 96% 4%, rgba(245, 158, 11, 0.085), transparent 70%);
}
.bento-card:nth-child(4) {
  background-image: radial-gradient(280px 160px at 96% 4%, rgba(236, 72, 153, 0.075), transparent 70%);
}
.bento-card:nth-child(1) .bento-value {
  background: var(--grad-brand);
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
}
.bento-card:nth-child(2) .bento-value {
  background: var(--grad-jade);
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
}
.bento-card:nth-child(3) .bento-value {
  background: var(--grad-gold);
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
}
.bento-card:hover {
  transform: translateY(-2px);
  border-color: var(--line-strong);
  box-shadow: 0 12px 32px rgba(41, 24, 14, 0.085), 0 1px 3px rgba(41, 24, 14, 0.04);
}
:global(html[data-theme='dark']) .bento-card:hover {
  box-shadow: 0 14px 36px rgba(0, 0, 0, 0.6);
}

.bento-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 16px;
}
.bento-top-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.bento-title {
  font-size: 14px;
  font-weight: 600;
  color: var(--text);
  letter-spacing: -0.01em;
}
.bento-hint {
  font-size: 11.5px;
}
.bento-value {
  font-size: 32px;
  font-weight: 700;
  letter-spacing: -0.035em;
  line-height: 1.1;
  margin-top: 8px;
  color: var(--text);
}
.bento-sub {
  font-size: 12.5px;
  color: var(--muted);
  margin-top: 4px;
}

/* In-card trend line (throughput / new accounts) */
.bento-chart {
  width: 100%;
  min-height: 0;
}

.head-metrics {
  display: flex;
  align-items: flex-start;
  gap: 18px;
  flex-shrink: 0;
}
.mini-metric {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 2px;
}
.mini-val {
  font-size: 16px;
  font-weight: 700;
  letter-spacing: -0.02em;
  color: var(--text);
}
.mini-lbl {
  font-size: 11.5px;
  color: var(--muted);
}

/* Card 3 Spectrum Gauge */
.mode-pills {
  display: inline-flex;
  padding: 2px;
  border-radius: var(--radius-pill);
  background: var(--surface-2);
}
.mode-pill {
  border: none;
  background: transparent;
  color: var(--muted);
  font-size: 11.5px;
  font-weight: 500;
  padding: 4px 10px;
  border-radius: var(--radius-pill);
  cursor: pointer;
  transition: background-color 180ms var(--ease), color 180ms var(--ease);
}
.mode-pill.active {
  background: var(--surface);
  color: var(--text);
  font-weight: 600;
  box-shadow: var(--shadow-sm);
}
:global(html[data-theme='dark']) .mode-pill.active {
  background: #3a3a3c;
}

.spectrum-gauge {
  margin-top: auto;
  padding-top: 8px;
}
.spectrum-track {
  position: relative;
  height: 22px;
  border-radius: var(--radius-pill);
  background: linear-gradient(90deg, #ff3b30 0%, #ff9500 48%, #34c759 100%);
  box-shadow: inset 0 1px 2px rgba(0, 0, 0, 0.12);
}
.spectrum-track.reversed {
  background: linear-gradient(90deg, #34c759 0%, #ff9500 58%, #ff3b30 100%);
}
.spectrum-glass-thumb {
  position: absolute;
  top: 50%;
  width: 26px;
  height: 28px;
  border-radius: 10px;
  background: rgba(255, 255, 255, 0.78);
  border: 1.5px solid rgba(255, 255, 255, 0.92);
  box-shadow: 0 4px 14px rgba(15, 23, 42, 0.24), inset 0 1px 0 rgba(255, 255, 255, 0.95);
  backdrop-filter: blur(10px);
  -webkit-backdrop-filter: blur(10px);
  transform: translate(-50%, -50%);
  transition: left 520ms var(--spring-snappy);
}
.spectrum-ticks {
  display: flex;
  justify-content: space-between;
  font-size: 11px;
  color: var(--faint);
  margin-top: 8px;
}

/* Card 4 Waffle Dot Matrix */
.waffle-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 14px;
  margin-top: auto;
}
.waffle-col {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 5px;
  padding: 10px;
  border: 1px solid transparent;
  border-radius: var(--radius-md);
  background: var(--surface-2);
  text-align: left;
  cursor: pointer;
  transition: transform 180ms var(--spring-snappy), border-color 180ms var(--ease),
    background-color 180ms var(--ease);
}
.waffle-col:hover {
  transform: translateY(-2px);
  border-color: var(--line-strong);
  background: var(--surface-hover);
}
.waffle-col:active {
  transform: scale(0.97);
}
.waffle-num {
  font-size: 20px;
  font-weight: 700;
  letter-spacing: -0.03em;
  color: var(--text);
}
.waffle-name {
  font-size: 11.5px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  max-width: 100%;
}
.waffle-dots {
  display: grid;
  grid-template-columns: repeat(5, 1fr);
  gap: 4px;
  margin-top: 4px;
}
.waffle-dot {
  width: 7px;
  height: 7px;
  border-radius: 2.5px;
  background: var(--line-strong);
  opacity: 0.45;
  transition: background-color 300ms var(--ease), transform 300ms var(--spring-snappy),
    opacity 240ms var(--ease);
}
.waffle-dot.lit {
  opacity: 1;
}

.empty-inline {
  grid-column: 1 / -1;
  font-size: 12.5px;
  padding: 12px 0;
}
</style>
