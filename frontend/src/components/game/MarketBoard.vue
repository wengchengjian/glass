<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, shallowRef, watch } from 'vue'
import { gameApi } from '@/api'
import LiveBadge from './LiveBadge.vue'
import type { MarketOverview } from '@/types/api'

const props = withDefaults(
  defineProps<{
    game: string
    days?: number
  }>(),
  { days: 30 },
)

const data = shallowRef<MarketOverview | null>(null)
const loading = shallowRef(false)
const failed = shallowRef(false)
const progress = shallowRef(0)
const windowDays = shallowRef(props.days)
const tab = shallowRef<'flow' | 'price' | 'agent'>('flow')
const visible = shallowRef(false)
const autoRefresh = shallowRef(true)
const lastUpdated = shallowRef<number | null>(null)
const refreshing = shallowRef(false)
let pollTimer = 0
let revealed = false
const sentinel = ref<HTMLElement | null>(null)

const WINDOWS = [7, 30, 90] as const
const TABS = [
  { key: 'flow', label: '供需与流动性' },
  { key: 'price', label: '价格结构' },
  { key: 'agent', label: '属性阶梯' },
] as const

let raf = 0
let abort: AbortController | null = null
let observer: IntersectionObserver | null = null

const BANDS = ['<¥500', '¥500–1k', '¥1k–2k', '¥2k–5k', '¥5k+']

const PAD = { l: 56, r: 20, t: 20, b: 30 }
const PAD_FLOW = { l: 56, r: 56, t: 20, b: 30 }
const PAD_H = { l: 70, r: 70, t: 20, b: 30 }
const W_FULL = 1100
const W_HALF = 620
const H_FLOW = 300
const H_HALF = 300

function easeOutCubic(t: number): number {
  return 1 - Math.pow(1 - t, 3)
}

function animate(force = false): void {
  cancelAnimationFrame(raf)
  if (!force && window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
    progress.value = 1
    return
  }
  const start = performance.now()
  const duration = 820
  const tick = (now: number): void => {
    const t = Math.min(1, (now - start) / duration)
    progress.value = easeOutCubic(t)
    if (t < 1) raf = requestAnimationFrame(tick)
  }
  progress.value = 0
  raf = requestAnimationFrame(tick)
}

function maybeAnimate(): void {
  if (visible.value && data.value) animate()
}

async function load(silent = false): Promise<void> {
  if (!props.game) return
  abort?.abort()
  const ctrl = new AbortController()
  abort = ctrl
  if (silent) refreshing.value = true
  else loading.value = true
  failed.value = false
  try {
    const res = await gameApi.market(props.game, windowDays.value, silent)
    if (ctrl.signal.aborted) return
    const changed = !data.value || JSON.stringify(res) !== JSON.stringify(data.value)
    if (changed) data.value = res
    lastUpdated.value = Date.now()
    if (!silent) {
      progress.value = 0
      maybeAnimate()
    } else if (changed && progress.value === 0) {
      progress.value = 1
    }
  } catch {
    if (ctrl.signal.aborted) return
    failed.value = true
  } finally {
    if (!ctrl.signal.aborted) {
      loading.value = false
      refreshing.value = false
    }
  }
}

function isBoardVisible(): boolean {
  const el = document.querySelector('#market-board')
  if (!el) return true
  const rect = el.getBoundingClientRect()
  return rect.bottom > 0 && rect.top < window.innerHeight
}

function pollDue(): boolean {
  return Boolean(
    autoRefresh.value &&
      !document.hidden &&
      isBoardVisible() &&
      props.game &&
      (!lastUpdated.value || Date.now() - lastUpdated.value >= 25_000),
  )
}

function onVisibility(): void {
  if (pollDue()) void load(true)
}

function startTimers(): void {
  pollTimer = window.setInterval(() => {
    if (pollDue()) void load(true)
  }, 5_000)
  document.addEventListener('visibilitychange', onVisibility)
}

function stopTimers(): void {
  window.clearInterval(pollTimer)
  document.removeEventListener('visibilitychange', onVisibility)
}

onMounted(async () => {
  await load()
  await nextTick()
  setupReveal()
  startTimers()
})

onUnmounted(() => {
  cancelAnimationFrame(raf)
  abort?.abort()
  observer?.disconnect()
  stopTimers()
})

// The board is the last section of a long page: watching its own top fires while the
// charts are still below the fold, so the reveal would finish unseen. A 1px sentinel
// right above the tabs starts the animation only when the chart area is approaching.
function setupReveal(): void {
  if (revealed || observer || !sentinel.value) return
  observer = new IntersectionObserver(
    (entries) => {
      if (entries.some((entry) => entry.isIntersecting)) {
        visible.value = true
        revealed = true
        maybeAnimate()
        observer?.disconnect()
        observer = null
      }
    },
    { rootMargin: '0px 0px -24% 0px' },
  )
  observer.observe(sentinel.value)
}

watch(data, async () => {
  await nextTick()
  setupReveal()
})

watch(() => props.game, () => { void load() })

function setWindow(days: number): void {
  if (windowDays.value === days) return
  windowDays.value = days
  void load()
}

function setTab(next: 'flow' | 'price' | 'agent'): void {
  if (tab.value === next) return
  tab.value = next
  animate()
}

/* ── formatting ─────────────────────────────────────────────────── */

function niceMax(value: number): number {
  if (!Number.isFinite(value) || value <= 0) return 1
  const exp = Math.pow(10, Math.floor(Math.log10(value)))
  const base = value / exp
  const step = [1, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10].find((s) => base <= s) ?? 10
  return step * exp
}

function fmtPrice(value: number): string {
  if (value >= 10000) return `${(value / 10000).toFixed(value >= 100000 ? 0 : 1)}w`
  if (value >= 1000) return `${(value / 1000).toFixed(value >= 10000 ? 0 : 1)}k`
  return String(Math.round(value))
}

function fmtInt(value: number): string {
  return Math.round(value).toLocaleString('zh-CN')
}

function fmtDay(day: string): string {
  return day.slice(5)
}

function polyline(points: Array<[number, number]>): string {
  return points.map(([x, y]) => `${x.toFixed(1)},${y.toFixed(1)}`).join(' ')
}

/* ── KPI ────────────────────────────────────────────────────────── */

const kpi = computed(() => {
  const daily = data.value?.daily || []
  if (!daily.length) return null
  const last = daily.at(-1)!
  const weekAgo = daily.at(-8)
  const inventoryDelta = weekAgo?.inventory
    ? Math.round(((last.inventory - weekAgo.inventory) / weekAgo.inventory) * 100)
    : null
  return {
    inventory: Math.round(last.inventory * progress.value),
    inventoryDelta,
    newCount: Math.round(last.new_count * progress.value),
    median: Math.round((last.median ?? 0) * progress.value),
    dom: data.value!.dom_median * progress.value,
  }
})

/* ── A. supply flow ─────────────────────────────────────────────── */

const flow = computed(() => {
  const daily = data.value?.daily || []
  const n = daily.length
  if (!n) return null
  const plotW = W_FULL - PAD_FLOW.l - PAD_FLOW.r
  const plotH = H_FLOW - PAD_FLOW.t - PAD_FLOW.b
  const leftMax = niceMax(Math.max(...daily.map((d) => Math.max(d.new_count, d.delisted)), 1))
  const rightMax = niceMax(Math.max(...daily.map((d) => d.inventory), 1))
  const slot = plotW / n
  const barW = Math.max(1.5, Math.min(16, slot * 0.32))
  const gap = Math.max(0.8, barW * 0.25)
  const yLeft = (v: number): number => PAD_FLOW.t + plotH - (v / leftMax) * plotH
  const yRight = (v: number): number => PAD_FLOW.t + plotH - (v / rightMax) * plotH
  const bars = daily.map((d, i) => {
    const cx = PAD_FLOW.l + slot * (i + 0.5)
    const grow = easeOutCubic(Math.min(1, Math.max(0, progress.value * 1.45 - i * 0.04)))
    return {
      day: d.day,
      newX: cx - barW - gap / 2,
      newH: Math.max(0, (PAD_FLOW.t + plotH - yLeft(d.new_count)) * grow),
      delX: cx + gap / 2,
      delH: Math.max(0, (PAD_FLOW.t + plotH - yLeft(d.delisted)) * grow),
      base: PAD_FLOW.t + plotH,
    }
  })
  const inventory = daily.map((d, i) => [
    PAD_FLOW.l + slot * (i + 0.5),
    yRight(d.inventory),
  ] as [number, number])
  const leftTicks = [0, 0.5, 1].map((ratio) => ({
    value: Math.round(leftMax * ratio),
    y: yLeft(leftMax * ratio),
  }))
  const rightTicks = [0, 0.5, 1].map((ratio) => ({
    value: Math.round(rightMax * ratio),
    y: yRight(rightMax * ratio),
  }))
  const labelEvery = Math.max(1, Math.ceil(n / 8))
  const xLabels = daily
    .map((d, i) => ({ i, day: d.day }))
    .filter(({ i }) => i % labelEvery === 0 || i === n - 1)
    .map(({ i, day }) => ({ x: PAD_FLOW.l + slot * (i + 0.5), text: fmtDay(day) }))
  const peak = daily.reduce((best, d, i) => (d.new_count > daily[best].new_count ? i : best), 0)
  return {
    plotW, plotH, slot, barW, bars, inventory, leftTicks, rightTicks, xLabels,
    clipW: Math.max(0.5, plotW * progress.value),
    peak: daily[peak]?.day.slice(5) || '',
    peakValue: daily[peak]?.new_count || 0,
    peakX: PAD_FLOW.l + slot * (peak + 0.5),
    peakY: yLeft(daily[peak]?.new_count ?? 0),
    peakNoteY: Math.max(PAD_FLOW.t + 10, yLeft(daily[peak]?.new_count ?? 0) - 14),
  }
})

/* ── B. price band ──────────────────────────────────────────────── */

const price = computed(() => {
  const daily = data.value?.daily || []
  const pts = daily.filter((d) => d.median != null)
  const n = pts.length
  if (!n) return null
  const plotW = W_FULL - PAD.l - PAD.r
  const plotH = H_FLOW - PAD.t - PAD.b
  const max = niceMax(Math.max(...pts.map((d) => d.p75 ?? d.median ?? 0), 1) * 1.05)
  const stepX = n > 1 ? plotW / (n - 1) : 0
  const xOf = (i: number): number => PAD.l + (n > 1 ? stepX * i : plotW / 2)
  const yOf = (v: number): number => PAD.t + plotH - (v / max) * plotH
  const median = pts.map((d, i) => [xOf(i), yOf(d.median ?? 0)] as [number, number])
  const upper = pts.map((d, i) => [xOf(i), yOf(d.p75 ?? d.median ?? 0)] as [number, number])
  const lower = pts.map((d, i) => [xOf(i), yOf(d.p25 ?? d.median ?? 0)] as [number, number])
  const bandPath =
    upper.length > 1
      ? `M${polyline(upper)}L${[...lower].reverse().map(([x, y]) => `${x.toFixed(1)},${y.toFixed(1)}`).join('L')}Z`
      : ''
  const ticks = [0, 0.5, 1].map((ratio) => ({ value: Math.round(max * ratio), y: yOf(max * ratio) }))
  const labelEvery = Math.max(1, Math.ceil(n / 8))
  const xLabels = pts
    .map((d, i) => ({ i, day: d.day }))
    .filter(({ i }) => i % labelEvery === 0 || i === n - 1)
    .map(({ i, day }) => ({ x: xOf(i), text: fmtDay(day) }))
  const last = pts[n - 1]
  return {
    plotW, plotH, median, bandPath, ticks, xLabels,
    clipW: Math.max(0.5, plotW * progress.value),
    lastPoint: median[n - 1],
    lastMedian: last.median ?? 0,
    lastDay: fmtDay(last.day),
  }
})

/* ── C. price band composition ──────────────────────────────────── */

const bandMix = computed(() => {
  const bands = data.value?.bands || []
  const n = bands.length
  if (!n) return null
  const plotW = W_HALF - PAD.l - PAD.r
  const plotH = H_HALF - PAD.t - PAD.b
  const slot = plotW / n
  const barW = Math.max(3, Math.min(13, slot * 0.62))
  const totals = bands.map((b) => b.counts.reduce((sum, v) => sum + v, 0))
  const cols = bands.map((b, i) => {
    const total = totals[i] || 1
    let cursor = 0
    const grow = easeOutCubic(Math.min(1, Math.max(0, progress.value * 1.35 - i * 0.02)))
    const cells = b.counts.map((count, band) => {
      const height = (count / total) * plotH * grow
      const y = PAD.t + plotH - cursor - height
      cursor += height
      return { band, y, height }
    })
    return { x: PAD.l + slot * (i + 0.5) - barW / 2, cells }
  })
  const labelEvery = Math.max(1, Math.ceil(n / 5))
  const xLabels = bands
    .map((b, i) => ({ i, day: b.day }))
    .filter(({ i }) => i % labelEvery === 0 || i === n - 1)
    .map(({ i, day }) => ({ x: PAD.l + slot * (i + 0.5), text: fmtDay(day) }))
  const latest = bands[n - 1]
  const latestTotal = latest.counts.reduce((s, v) => s + v, 0) || 1
  const yTicks = [0, 0.5, 1].map((ratio) => ({
    pct: Math.round(ratio * 100),
    y: PAD.t + plotH - ratio * plotH,
  }))
  return {
    plotW, plotH, cols, xLabels, barW, yTicks,
    legend: BANDS.map((label, band) => ({
      label,
      share: Math.round(((latest.counts[band] || 0) / latestTotal) * 100),
    })),
  }
})

/* ── D. days on market ──────────────────────────────────────────── */

const dom = computed(() => {
  const buckets = data.value?.dom || []
  const total = buckets.reduce((sum, b) => sum + b.count, 0)
  if (!total) return null
  const plotW = W_HALF - PAD_H.l - PAD_H.r
  const rowH = (H_HALF - PAD_H.t - PAD_H.b) / buckets.length
  const max = Math.max(...buckets.map((b) => b.count), 1)
  return {
    median: data.value?.dom_median ?? 0,
    rows: buckets.map((b, i) => {
      const grow = easeOutCubic(Math.min(1, Math.max(0, progress.value * 1.5 - i * 0.05)))
      return {
        label: b.label,
        y: PAD_H.t + rowH * i + rowH * 0.16,
        h: rowH * 0.66,
        w: (b.count / max) * plotW * grow,
        value: b.count,
        share: total ? Math.round((b.count / total) * 100) : 0,
      }
    }),
  }
})

/* ── E. agent ladder ────────────────────────────────────────────── */

const LADDER_COLORS = ['var(--mk-l1)', 'var(--mk-l2)', 'var(--mk-l3)', 'var(--mk-l4)']
const LADDER_DASH = ['none', '5 3', '2 2', '1 2']

const ladder = computed(() => {
  const agents = (data.value?.agents || []).filter((a) => a.levels.length >= 2).slice(0, 4)
  if (!agents.length) return null
  const labelWidth = 132
  const plotW = W_FULL - PAD.l - labelWidth
  const plotH = H_FLOW - PAD.t - PAD.b
  const levels = Array.from(new Set(agents.flatMap((a) => a.levels.map((l) => l.c)))).sort(
    (a, b) => a - b,
  )
  const max = niceMax(Math.max(...agents.flatMap((a) => a.levels.map((l) => l.median)), 1) * 1.05)
  const xOf = (c: number): number =>
    PAD.l + (levels.length > 1 ? (plotW / (levels.length - 1)) * levels.indexOf(c) : plotW / 2)
  const yOf = (v: number): number => PAD.t + plotH - (v / max) * plotH
  const lastLevel = levels[levels.length - 1]
  const series = agents.map((agent, ai) => {
    const pts = agent.levels.map((l) => [xOf(l.c), yOf(l.median)] as [number, number])
    const last = pts[pts.length - 1]
    return {
      name: agent.name,
      color: LADDER_COLORS[ai % LADDER_COLORS.length],
      dash: LADDER_DASH[ai % LADDER_DASH.length],
      points: pts,
      lastPoint: last ?? [PAD.l, yOf(0)],
      isTail: agent.levels[agent.levels.length - 1]?.c === lastLevel,
      label: { x: 0, y: 0 },
      dots: agent.levels.map((l) => ({
        x: xOf(l.c),
        y: yOf(l.median),
        r: 2.8 + Math.min(3.4, Math.log2(l.count + 1) * 0.7),
        median: l.median,
        count: l.count,
      })),
    }
  })
  // Series that stop before the last constellation get a label beside their last dot;
  // the rest share a right-hand column with a minimum gap so names never stack.
  const labelRows = series
    .map((s, i) => ({ i, y: s.lastPoint[1], text: s.name, color: s.color }))
    .filter((row) => series[row.i]?.isTail)
    .sort((a, b) => a.y - b.y)
  const minGap = 14
  labelRows.forEach((row, idx) => {
    if (idx > 0) row.y = Math.max(row.y, labelRows[idx - 1].y + minGap)
  })
  const bottom = PAD.t + plotH
  const overflow = (labelRows[labelRows.length - 1]?.y ?? 0) - bottom
  if (overflow > 0) labelRows.forEach((row) => (row.y -= overflow))
  const labelX = PAD.l + plotW + 10
  labelRows.forEach((row) => {
    const target = series[row.i]
    if (target) target.label = { x: labelX, y: row.y }
  })
  series.forEach((s) => {
    if (!s.isTail) s.label = { x: s.lastPoint[0] + 10, y: s.lastPoint[1] + 16 }
  })
  const ticks = [0, 0.5, 1].map((ratio) => ({ value: Math.round(max * ratio), y: yOf(max * ratio) }))
  const xLabels = levels.map((c) => ({ x: xOf(c), text: `${c}命` }))
  return {
    plotW, plotH, series, ticks, xLabels,
    clipW: Math.max(0.5, plotW * progress.value),
  }
})

/* ── F. agent supply ────────────────────────────────────────────── */

const supply = computed(() => {
  const agents = (data.value?.agents || []).slice(0, 8)
  if (!agents.length) return null
  const plotW = W_FULL - PAD.l - 150
  const rowH = (H_HALF - PAD.t - PAD.b) / agents.length
  const max = Math.max(...agents.map((a) => a.total), 1)
  return {
    plotW,
    rows: agents.map((a, i) => {
      const grow = easeOutCubic(Math.min(1, Math.max(0, progress.value * 1.5 - i * 0.04)))
      return {
        name: a.name,
        cy: PAD.t + rowH * (i + 0.5),
        x: PAD.l + (a.total / max) * plotW * grow,
        total: a.total,
        median: a.median,
      }
    }),
  }
})

/* ── G. valuation spread ───────────────────────────────────────── */

const valuation = computed(() => {
  const buckets = data.value?.valuation || []
  const total = buckets.reduce((sum, b) => sum + b.count, 0)
  if (!total) return null
  const plotW = W_HALF - PAD.l - PAD.r
  const plotH = H_HALF - PAD.t - PAD.b
  const slot = plotW / buckets.length
  const barW = Math.min(32, slot * 0.54)
  const max = Math.max(...buckets.map((b) => b.count), 1)
  return {
    bars: buckets.map((b, i) => {
      const grow = easeOutCubic(Math.min(1, Math.max(0, progress.value * 1.45 - i * 0.04)))
      const h = (b.count / max) * plotH * grow
      return {
        x: PAD.l + slot * (i + 0.5) - barW / 2,
        y: PAD.t + plotH - h,
        w: barW,
        h,
        label: b.label,
        value: b.count,
        bargain: i < 2,
      }
    }),
    xLabels: buckets.map((b, i) => ({ x: PAD.l + slot * (i + 0.5), text: b.label })),
    base: PAD.t + plotH,
    max,
  }
})

/* ── H. listing hours ──────────────────────────────────────────── */

const hours = computed(() => {
  const buckets = data.value?.hours || []
  const total = buckets.reduce((sum, b) => sum + b.count, 0)
  if (!total) return null
  const plotW = W_HALF - PAD.l - PAD.r
  const plotH = H_HALF - PAD.t - PAD.b
  const slot = plotW / buckets.length
  const barW = Math.max(2, slot * 0.6)
  const max = Math.max(...buckets.map((b) => b.count), 1)
  const peak = buckets.reduce((best, b, i) => (b.count > buckets[best].count ? i : best), 0)
  return {
    bars: buckets.map((b, i) => {
      const grow = easeOutCubic(Math.min(1, Math.max(0, progress.value * 1.45 - i * 0.01)))
      const h = (b.count / max) * plotH * grow
      return {
        x: PAD.l + slot * (i + 0.5) - barW / 2,
        y: PAD.t + plotH - h,
        w: barW,
        h,
        peak: i === peak,
      }
    }),
    xLabels: [0, 6, 12, 18, 23].map((h) => ({
      x: PAD.l + slot * (h + 0.5),
      text: `${h}时`,
    })),
    peakLabel: `${peak} 时`,
    peakValue: buckets[peak]?.count ?? 0,
    total,
    max,
  }
})

const hasAnything = computed(() => Boolean(flow.value || price.value || ladder.value || supply.value))

const todayCst = new Date(Date.now() + 8 * 3600 * 1000).toISOString().slice(0, 10)
const partialToday = computed(() => data.value?.daily.at(-1)?.day === todayCst)
</script>

<template>
  <section id="market-board" class="board">
    <svg class="pattern-defs" aria-hidden="true" width="0" height="0">
      <defs>
        <pattern id="mk-rung-ink" width="9" height="4" patternUnits="userSpaceOnUse">
          <line class="rung-ink" x1="0" y1="3" x2="9" y2="3" />
        </pattern>
        <pattern id="mk-rung-soft" width="9" height="4" patternUnits="userSpaceOnUse">
          <line class="rung-soft" x1="0" y1="3" x2="9" y2="3" />
        </pattern>
        <pattern id="mk-tick-ink" width="4" height="10" patternUnits="userSpaceOnUse">
          <line class="rung-ink" x1="2" y1="0" x2="2" y2="10" />
        </pattern>
        <pattern id="mk-tick-soft" width="4" height="10" patternUnits="userSpaceOnUse">
          <line class="rung-soft" x1="2" y1="0" x2="2" y2="10" />
        </pattern>
        <pattern id="mk-tick-hero" width="4" height="10" patternUnits="userSpaceOnUse">
          <line class="rung-hero" x1="2" y1="0" x2="2" y2="10" />
        </pattern>
        <pattern id="mk-hatch" width="4" height="4" patternUnits="userSpaceOnUse">
          <line class="hatch" x1="0.5" y1="0" x2="0.5" y2="4" />
        </pattern>
      </defs>
    </svg>

    <header class="board-head">
      <div class="head-copy">
        <div class="eyebrow">MARKET ANATOMY · {{ windowDays }}D WINDOW</div>
        <h2>市场解剖</h2>
        <p class="faint">
          挂牌流、价格带、结构迁移、成交速度、属性阶梯与估值偏离，全部来自 catalog 明细并按北京时间归日。
        </p>
      </div>
      <div class="head-actions">
        <div class="segmented">
          <button
            v-for="w in WINDOWS"
            :key="w"
            type="button"
            class="seg-btn"
            :class="{ active: windowDays === w }"
            :disabled="loading"
            @click="setWindow(w)"
          >
            {{ w }}天
          </button>
        </div>
        <LiveBadge
          :auto-refresh="autoRefresh"
          :last-updated="lastUpdated"
          :refreshing="refreshing"
          @toggle="autoRefresh = !autoRefresh"
        />
        <button
          type="button"
          class="replay-btn icon-only"
          :disabled="loading || refreshing"
          title="立即刷新"
          aria-label="立即刷新"
          @click="load(true)"
        >
          ↻
        </button>
        <button type="button" class="replay-btn" :disabled="loading" @click="animate(true)">
          <svg viewBox="0 0 16 16" aria-hidden="true">
            <path d="M8 3a5 5 0 1 1-4.5 2.8" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
            <path d="M3.2 2.6v3.2h3.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" />
          </svg>
          重播
        </button>
      </div>
    </header>

    <div v-if="failed" class="empty-state">市场数据加载失败，稍后重试。</div>
    <div v-else-if="loading && !data" class="kpi-strip">
      <div v-for="i in 4" :key="i" class="skeleton kpi-skeleton" />
    </div>
    <div v-else-if="!hasAnything" class="empty-state">
      窗口内没有足够数据。等抓取积累几天后再看。
    </div>

    <template v-else>
      <div v-if="kpi" class="kpi-strip">
        <div class="kpi">
          <span class="kpi-label">在售库存</span>
          <span class="kpi-value mono">{{ fmtInt(kpi.inventory) }}</span>
          <span v-if="kpi.inventoryDelta !== null" class="kpi-note" :class="{ down: kpi.inventoryDelta < 0 }">
            较 7 天前 {{ kpi.inventoryDelta > 0 ? '+' : '' }}{{ kpi.inventoryDelta }}%
          </span>
        </div>
        <div class="kpi">
          <span class="kpi-label">今日新增</span>
          <span class="kpi-value mono">{{ fmtInt(kpi.newCount) }}</span>
          <span class="kpi-note">挂牌数</span>
        </div>
        <div class="kpi">
          <span class="kpi-label">中位挂牌价</span>
          <span class="kpi-value mono gold">¥{{ fmtInt(kpi.median) }}</span>
          <span class="kpi-note">当日新增样本</span>
        </div>
        <div class="kpi">
          <span class="kpi-label">中位在售天数</span>
          <span class="kpi-value mono">{{ kpi.dom.toFixed(1) }}<small>天</small></span>
          <span class="kpi-note">已下架样本</span>
        </div>
      </div>

      <div ref="sentinel" class="sentinel" aria-hidden="true" />

      <nav class="tabs" role="tablist" aria-label="市场图表分类">
        <button
          v-for="item in TABS"
          :key="item.key"
          type="button"
          role="tab"
          class="tab-btn"
          :class="{ active: tab === item.key }"
          :aria-selected="tab === item.key"
          @click="setTab(item.key)"
        >
          {{ item.label }}
        </button>
      </nav>

      <div :key="tab" class="panel">
        <!-- 供需与流动性 -->
        <template v-if="tab === 'flow'">
          <article v-if="flow" class="card chart-card wide">
            <header>
              <h3>每天有多少号上架，又有多少下架</h3>
              <p class="sub">
                <span class="key ink" />新增 <span class="key soft" />下架 <span class="key accent" />在售库存（右轴）· 近 {{ windowDays }} 天<template v-if="partialToday">
                  · 今日进行中</template>
              </p>
            </header>
            <svg :viewBox="`0 0 ${W_FULL} ${H_FLOW}`" class="chart" role="img"
              :aria-label="`每日新增与下架账号数，峰值 ${flow.peak} 日 ${flow.peakValue} 个`">
              <defs>
                <clipPath id="mk-flow-clip">
                  <rect :x="PAD_FLOW.l" :y="0" :width="flow.clipW" :height="H_FLOW" />
                </clipPath>
              </defs>
              <g class="grid">
                <line v-for="t in flow.leftTicks" :key="t.y" :x1="PAD_FLOW.l" :x2="W_FULL - PAD_FLOW.r" :y1="t.y" :y2="t.y" />
                <text v-for="t in flow.leftTicks" :key="`l${t.y}`" :x="PAD_FLOW.l - 6" :y="t.y + 3" text-anchor="end">{{ t.value }}</text>
                <text v-for="t in flow.rightTicks" :key="`r${t.y}`" :x="W_FULL - PAD_FLOW.r + 6" :y="t.y + 3" class="right-axis">{{ t.value }}</text>
              </g>
              <g>
                <rect
                  v-for="b in flow.bars"
                  :key="`n${b.day}`"
                  class="bar new"
                  :x="b.newX"
                  :y="b.base - b.newH"
                  :width="flow.barW"
                  :height="b.newH"
                />
                <rect
                  v-for="b in flow.bars"
                  :key="`d${b.day}`"
                  class="bar del"
                  :x="b.delX"
                  :y="b.base - b.delH"
                  :width="flow.barW"
                  :height="b.delH"
                />
              </g>
              <g clip-path="url(#mk-flow-clip)">
                <polyline class="inv-line" :points="polyline(flow.inventory)" />
              </g>
              <g v-if="progress > 0.85" class="peak-note">
                <line
                  :x1="flow.peakX"
                  :x2="flow.peakX"
                  :y1="flow.peakY - 4"
                  :y2="flow.peakNoteY + 4"
                  stroke="var(--gold)"
                  stroke-width="0.8"
                />
                <text :x="flow.peakX" :y="flow.peakNoteY" text-anchor="middle">
                  峰值 {{ flow.peakValue }}
                </text>
              </g>
              <g class="axis">
                <text v-for="l in flow.xLabels" :key="l.text + l.x" :x="l.x" :y="H_FLOW - 10" text-anchor="middle">
                  {{ l.text }}
                </text>
              </g>
            </svg>
            <footer class="src">每日挂牌流 · 新增/下架/库存 · catalog accounts</footer>
          </article>

          <article v-if="dom" class="card chart-card">
            <header>
              <h3>好号大约 {{ dom.median.toFixed(1) }} 天被买走</h3>
              <p class="sub">从首次上架到下架的天数分布 · 只看已下架样本</p>
            </header>
            <svg :viewBox="`0 0 ${W_HALF} ${H_HALF}`" class="chart" role="img" aria-label="在售天数分布">
              <g v-for="row in dom.rows" :key="row.label">
                <text :x="PAD_H.l - 8" :y="row.y + row.h * 0.72" text-anchor="end" class="row-label">{{ row.label }}</text>
                <rect class="bar dom" :x="PAD_H.l" :y="row.y" :width="Math.max(0, row.w)" :height="row.h" :rx="row.h / 2" />
                <text :x="PAD_H.l + Math.max(0, row.w) + 6" :y="row.y + row.h * 0.72" class="row-value">
                  {{ row.value }}<tspan class="row-share"> · {{ row.share }}%</tspan>
                </text>
              </g>
              <line class="base" :x1="PAD_H.l" :x2="W_HALF - PAD_H.r" :y1="H_HALF - PAD_H.b" :y2="H_HALF - PAD_H.b" />
            </svg>
            <footer class="src">在售天数 · first_seen→inactive · 分档计数</footer>
          </article>

          <article v-if="hours" class="card chart-card">
            <header>
              <h3>{{ hours.peakLabel }} 上架最多</h3>
              <p class="sub">按北京时间的小时分布 · 峰值 {{ hours.peakValue }} 个 · 样本 {{ fmtInt(hours.total) }}</p>
            </header>
            <svg :viewBox="`0 0 ${W_HALF} ${H_HALF}`" class="chart" role="img" aria-label="上架时段分布">
              <g class="grid">
                <line :x1="PAD.l" :x2="W_HALF - PAD.r" :y1="PAD.t" :y2="PAD.t" />
                <text :x="PAD.l - 6" :y="PAD.t + 3" text-anchor="end">{{ hours.max }}</text>
              </g>
              <line class="base" :x1="PAD.l" :x2="W_HALF - PAD.r" :y1="PAD.t + (H_HALF - PAD.t - PAD.b)" :y2="PAD.t + (H_HALF - PAD.t - PAD.b)" />
              <rect
                v-for="(bar, i) in hours.bars"
                :key="i"
                class="bar"
                :class="bar.peak ? 'peak' : 'hour'"
                :x="bar.x"
                :y="bar.y"
                :width="bar.w"
                :height="Math.max(0, bar.h)" rx="2" />
              <g class="axis">
                <text v-for="l in hours.xLabels" :key="l.text" :x="l.x" :y="H_HALF - 10" text-anchor="middle">
                  {{ l.text }}
                </text>
              </g>
            </svg>
            <footer class="src">上架时段 · 北京时间 · 近 {{ windowDays }} 天</footer>
          </article>
        </template>

        <!-- 价格结构 -->
        <template v-else-if="tab === 'price'">
          <article v-if="price" class="card chart-card wide">
            <header>
              <h3>中位价在走，但更值得看的是带宽</h3>
              <p class="sub">
                <span class="key ink" />中位价 <span class="key band" />P25–P75 区间 · 仅统计当日新增挂牌
              </p>
            </header>
            <svg :viewBox="`0 0 ${W_FULL} ${H_FLOW}`" class="chart" role="img"
              :aria-label="`每日新挂牌中位价，最新 ${price.lastDay} 为 ${price.lastMedian} 元`">
              <defs>
                <clipPath id="mk-price-clip">
                  <rect :x="PAD.l" :y="0" :width="price.clipW" :height="H_FLOW" />
                </clipPath>
              </defs>
              <g class="grid">
                <line v-for="t in price.ticks" :key="t.y" :x1="PAD.l" :x2="W_FULL - PAD.r" :y1="t.y" :y2="t.y" />
                <text v-for="t in price.ticks" :key="`l${t.y}`" :x="PAD.l - 6" :y="t.y + 3" text-anchor="end">¥{{ fmtPrice(t.value) }}</text>
              </g>
              <g clip-path="url(#mk-price-clip)">
                <path v-if="price.bandPath" class="band" :d="price.bandPath" />
                <polyline class="median-line" :points="polyline(price.median)" />
                <circle
                  v-if="price.lastPoint"
                  class="last-dot"
                  :cx="price.lastPoint[0]"
                  :cy="price.lastPoint[1]"
                  r="3"
                />
              </g>
              <g class="axis">
                <text v-for="l in price.xLabels" :key="l.text + l.x" :x="l.x" :y="H_FLOW - 10" text-anchor="middle">
                  {{ l.text }}
                </text>
              </g>
            </svg>
            <footer class="src">价格带 · P25/中位/P75 · 当日新增挂牌</footer>
          </article>

          <article v-if="bandMix" class="card chart-card">
            <header>
              <h3>低价号占比在变多还是变少</h3>
              <p class="sub">价格档每日构成 · 最新一天：<template v-for="(l, i) in bandMix.legend" :key="l.label"><span v-if="i"> · </span>{{ l.label }} {{ l.share }}%</template></p>
            </header>
            <svg :viewBox="`0 0 ${W_HALF} ${H_HALF}`" class="chart" role="img" aria-label="每日价格档位构成堆叠图">
              <g class="grid">
                <line v-for="t in bandMix.yTicks" :key="t.pct" :x1="PAD.l" :x2="W_HALF - PAD.r" :y1="t.y" :y2="t.y" />
                <text v-for="t in bandMix.yTicks" :key="`p${t.pct}`" :x="PAD.l - 6" :y="t.y + 3" text-anchor="end">{{ t.pct }}%</text>
              </g>
              <g v-for="(col, ci) in bandMix.cols" :key="ci">
                <rect
                  v-for="cell in col.cells"
                  :key="cell.band"
                  :class="`band-fill b${cell.band}`"
                  :x="col.x"
                  :y="cell.y"
                  :width="bandMix.barW"
                  :height="Math.max(0, cell.height)"
                />
              </g>
              <g class="axis">
                <text v-for="l in bandMix.xLabels" :key="l.text + l.x" :x="l.x" :y="H_HALF - 10" text-anchor="middle">
                  {{ l.text }}
                </text>
              </g>
            </svg>
            <footer class="src">价格档构成 · 每日新增挂牌 · 5 档</footer>
          </article>

          <article v-if="valuation" class="card chart-card">
            <header>
              <h3>多少号真的低于估值</h3>
              <p class="sub">按 估值/挂牌价 分档 · 左侧两档为低于估值</p>
            </header>
            <svg :viewBox="`0 0 ${W_HALF} ${H_HALF}`" class="chart" role="img" aria-label="估值偏离分布">
              <line class="base" :x1="PAD.l" :x2="W_HALF - PAD.r" :y1="valuation.base" :y2="valuation.base" />
              <g v-for="bar in valuation.bars" :key="bar.label">
                <rect
                  class="bar"
                  :class="bar.bargain ? 'bargain' : 'rich'"
                  :x="bar.x"
                  :y="bar.y"
                  :width="bar.w"
                  :height="Math.max(0, bar.h)" rx="2" />
                <text :x="bar.x + bar.w / 2" :y="bar.y - 5" text-anchor="middle" class="bar-value">{{ bar.value }}</text>
              </g>
              <g class="axis">
                <text v-for="l in valuation.xLabels" :key="l.text" :x="l.x" :y="H_HALF - 10" text-anchor="middle">
                  {{ l.text }}
                </text>
              </g>
            </svg>
            <footer class="src">估值偏离 · value_ratio 分档 · 在售</footer>
          </article>
        </template>

        <!-- 角色阶梯 -->
        <template v-else>
          <article v-if="ladder" class="card chart-card wide">
            <header>
              <h3>同一属性，档位越高值多少钱</h3>
              <p class="sub">
                中位价随档位的变化 · 点大小 = 样本量 · 线尾直接标属性名
              </p>
            </header>
            <svg :viewBox="`0 0 ${W_FULL} ${H_FLOW}`" class="chart" role="img" aria-label="属性档位价格阶梯">
              <defs>
                <clipPath id="mk-ladder-clip">
                  <rect :x="PAD.l" :y="0" :width="ladder.clipW" :height="H_FLOW" />
                </clipPath>
              </defs>
              <g class="grid">
                <line v-for="t in ladder.ticks" :key="t.y" :x1="PAD.l" :x2="W_FULL - PAD.r" :y1="t.y" :y2="t.y" />
                <text v-for="t in ladder.ticks" :key="`l${t.y}`" :x="PAD.l - 6" :y="t.y + 3" text-anchor="end">¥{{ fmtPrice(t.value) }}</text>
              </g>
              <g clip-path="url(#mk-ladder-clip)">
                <g v-for="s in ladder.series" :key="s.name">
                  <polyline
                    class="ladder-line"
                    :points="polyline(s.points)"
                    :style="{ stroke: s.color, strokeDasharray: s.dash }"
                  />
                  <circle
                    v-for="dot in s.dots"
                    :key="`${s.name}-${dot.x}`"
                    :cx="dot.x"
                    :cy="dot.y"
                    :r="dot.r"
                    :style="{ stroke: s.color }"
                    class="ladder-dot"
                  />
                </g>
              </g>
              <g class="series-labels" :style="{ opacity: progress }">
                <text
                  v-for="s in ladder.series"
                  :key="`lbl-${s.name}`"
                  class="series-label"
                  :x="s.label.x"
                  :y="s.label.y + 3"
                  :style="{ fill: s.color }"
                >{{ s.name }}</text>
              </g>
              <g class="axis">
                <text v-for="l in ladder.xLabels" :key="l.text" :x="l.x" :y="H_FLOW - 10" text-anchor="middle">
                  {{ l.text }}
                </text>
              </g>
            </svg>
            <footer class="src">属性档位阶梯 · 各档位中位价 · 样本 ≥5 的档位</footer>
          </article>

          <article v-if="supply" class="card chart-card wide">
            <header>
              <h3>谁在供给端占大头</h3>
              <p class="sub">在售数量 Top {{ supply.rows.length }} · 右侧为该属性中位价</p>
            </header>
            <svg :viewBox="`0 0 ${W_FULL} ${H_HALF}`" class="chart" role="img" aria-label="属性在售数量排行">
              <g v-for="row in supply.rows" :key="row.name">
                <text :x="PAD.l - 10" :y="row.cy + 3.5" text-anchor="end" class="row-label">{{ row.name }}</text>
                <line class="track" :x1="PAD.l" :x2="PAD.l + supply.plotW" :y1="row.cy" :y2="row.cy" />
                <circle class="supply-dot" :cx="row.x" :cy="row.cy" r="4.2" />
                <text :x="W_FULL - 12" :y="row.cy + 3.5" text-anchor="end" class="row-value">
                  {{ row.total }}<tspan class="row-share"> · ¥{{ fmtPrice(row.median) }}</tspan>
                </text>
              </g>
            </svg>
            <footer class="src">属性供给 · 在售数量 · 中位价</footer>
          </article>

          <article v-else class="card chart-card empty-card">
            <header><h3>该游戏没有属性阶梯</h3></header>
            <p class="faint">只有带分组属性的数据才会生成这张图。</p>
          </article>
        </template>
      </div>
    </template>

  </section>
</template>

<style scoped>
.board {
  --board-del: var(--red);
  --board-inv: var(--accent);
  --board-grid: var(--line);
  --mk-ink: var(--text);
  --mk-soft: var(--faint);
  --mk-hero: var(--accent);
  --mk-l1: #faf6f1;
  --mk-l2: #a6998e;
  --mk-l3: #70645b;
  --mk-l4: #ff6b4a;
  --band-0: #2b211d;
  --band-1: #542d24;
  --band-2: #8a3a29;
  --band-3: #d95a38;
  --band-4: #fbbf24;
  margin-bottom: 18px;
}
.board .card {
  backdrop-filter: none;
  -webkit-backdrop-filter: none;
  background: var(--surface-solid);
}
:global(html[data-theme='light']) .board {
  --mk-l1: #1f1916;
  --mk-l2: #6c6159;
  --mk-l3: #a89c92;
  --mk-l4: #e14938;
  --band-0: #fef3e2;
  --band-1: #fed7aa;
  --band-2: #fb923c;
  --band-3: #f43f5e;
  --band-4: #9f1239;
}
.pattern-defs {
  position: absolute;
  width: 0;
  height: 0;
  overflow: hidden;
}
.rung-ink {
  stroke: var(--mk-ink);
  stroke-width: 1;
}
.rung-soft {
  stroke: var(--mk-l3);
  stroke-width: 1;
  opacity: 0.9;
}
.rung-hero {
  stroke: var(--mk-hero);
  stroke-width: 1;
}
.hatch {
  stroke: var(--mk-soft);
  stroke-width: 0.8;
  opacity: 0.4;
}

.board-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 18px;
  margin-bottom: 14px;
}
.board-head h2 {
  margin: 3px 0 6px;
  font-size: 22px;
  letter-spacing: -0.015em;
}
.head-copy p {
  margin: 0;
  font-size: 12px;
  max-width: 64ch;
  line-height: 1.65;
}
.head-actions {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-shrink: 0;
}

.segmented {
  display: inline-flex;
  padding: 3px;
  border-radius: 999px;
  border: 1px solid var(--line);
  background: var(--surface-2);
}
.seg-btn {
  border: none;
  background: transparent;
  color: var(--muted);
  font-size: 11.5px;
  font-weight: 600;
  padding: 5px 12px;
  border-radius: 999px;
  cursor: pointer;
  transition: background 0.18s var(--ease), color 0.18s var(--ease);
}
.seg-btn:hover:not(:disabled) {
  color: var(--text);
}
.seg-btn.active {
  background: var(--surface);
  color: var(--text);
  box-shadow: var(--shadow-sm);
}
.icon-only {
  padding: 6px 10px;
  font-size: 14px;
  line-height: 1;
}
.replay-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  border: 1px solid var(--line);
  background: var(--surface-2);
  color: var(--muted);
  font-size: 11.5px;
  font-weight: 600;
  padding: 6px 12px;
  border-radius: 999px;
  cursor: pointer;
  transition: color 0.18s var(--ease), border-color 0.18s var(--ease);
}
.replay-btn:hover:not(:disabled) {
  color: var(--text);
  border-color: var(--line-strong);
}
.replay-btn svg {
  width: 13px;
  height: 13px;
}

.kpi-strip {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 10px;
  margin-bottom: 14px;
}
@media (max-width: 760px) {
  .kpi-strip {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
.kpi {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 13px 15px;
  border-radius: var(--radius);
  border: 1px solid var(--line);
  background: var(--surface-2);
}
.kpi-label {
  font-size: 10.5px;
  letter-spacing: 0.09em;
  text-transform: uppercase;
  color: var(--faint);
  font-family: var(--font-mono);
}
.kpi-value {
  font-size: 26px;
  font-weight: 800;
  line-height: 1.05;
  font-variant-numeric: tabular-nums;
  letter-spacing: -0.02em;
}
.kpi-value.small {
  font-size: 20px;
}
.kpi-value.gold {
  color: var(--gold-bright);
}
.kpi-value small {
  font-size: 12px;
  font-weight: 600;
  color: var(--muted);
  margin-left: 2px;
}
.kpi-note {
  font-size: 10.5px;
  color: var(--faint);
}
.kpi-note.down {
  color: var(--green);
}
.kpi-skeleton {
  height: 78px;
  border-radius: var(--radius);
}

.sentinel {
  width: 100%;
  height: 1px;
  pointer-events: none;
}

.tabs {
  display: flex;
  gap: 4px;
  padding: 4px;
  border-radius: 12px;
  border: 1px solid var(--line);
  background: var(--surface-2);
  margin-bottom: 12px;
  width: fit-content;
}
.tab-btn {
  border: none;
  background: transparent;
  color: var(--muted);
  font-size: 12.5px;
  font-weight: 600;
  padding: 7px 16px;
  border-radius: 9px;
  cursor: pointer;
  transition: background 0.18s var(--ease), color 0.18s var(--ease);
}
.tab-btn:hover:not(.active) {
  color: var(--text);
}
.tab-btn.active {
  background: var(--surface-hover);
  color: var(--text);
  box-shadow: inset 0 0 0 1px var(--line-strong);
}

.panel {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px;
  animation: panel-in 0.4s var(--ease);
}
@keyframes panel-in {
  from {
    opacity: 0;
    transform: translateY(6px);
  }
  to {
    opacity: 1;
    transform: none;
  }
}
@media (prefers-reduced-motion: reduce) {
  .panel {
    animation: none;
  }
}
@media (max-width: 900px) {
  .panel {
    grid-template-columns: 1fr;
  }
}
.wide {
  grid-column: 1 / -1;
}

.chart-card {
  display: flex;
  flex-direction: column;
  padding: 15px 16px 11px;
  min-height: 0;
}
.chart-card header {
  margin-bottom: 8px;
}
.chart-card h3 {
  margin: 0 0 5px;
  font-size: 14.5px;
  font-weight: 700;
  letter-spacing: -0.01em;
}
.chart-card .sub {
  margin: 0;
  font-size: 11px;
  color: var(--muted);
  line-height: 1.6;
}
.empty-card {
  justify-content: center;
}

.key {
  display: inline-block;
  width: 8px;
  height: 8px;
  border-radius: 2px;
  margin-right: 4px;
  vertical-align: -0.5px;
  background: var(--muted);
}
.key.ink {
  background: var(--mk-ink);
}
.key.soft {
  background: var(--mk-soft);
  opacity: 0.75;
}
.key.accent {
  background: var(--mk-hero);
}
.key.band {
  background: repeating-linear-gradient(
    90deg,
    var(--mk-soft) 0 1px,
    transparent 1px 3px
  );
  opacity: 0.9;
}
.sep {
  color: var(--faint);
}

.chart {
  width: 100%;
  height: auto;
  display: block;
  overflow: visible;
}
.chart text {
  font-family: var(--font-mono);
  font-size: 9.5px;
  fill: var(--faint);
  font-variant-numeric: tabular-nums;
}
.peak-note text {
  fill: var(--gold-bright);
  font-size: 9.5px;
  font-weight: 600;
}
.chart .grid line {
  stroke: var(--board-grid);
  stroke-width: 0.6;
}
.chart .axis text {
  fill: var(--muted);
}
.chart .right-axis {
  fill: var(--faint);
}

.bar {
  shape-rendering: geometricPrecision;
}
.bar.new {
  fill: url(#mk-rung-ink);
}
.bar.del {
  fill: url(#mk-rung-soft);
}
.bar.dom {
  fill: var(--mk-l3);
}
.bar.bargain {
  fill: var(--mk-hero);
}
.bar.rich {
  fill: var(--mk-l3);
}
.bar.hour {
  fill: var(--mk-l3);
}
.bar.peak {
  fill: var(--mk-hero);
}

.inv-line {
  fill: none;
  stroke: var(--mk-hero);
  stroke-width: 1.2;
  stroke-linejoin: round;
  stroke-linecap: round;
}
.median-line {
  fill: none;
  stroke: var(--mk-ink);
  stroke-width: 1.3;
  stroke-linejoin: round;
  stroke-linecap: round;
}
.band {
  fill: url(#mk-hatch);
  stroke: none;
}
.last-dot {
  fill: var(--mk-ink);
  stroke: var(--bg);
  stroke-width: 1.4;
}
.ladder-line {
  fill: none;
  stroke-width: 1.2;
  stroke-linejoin: round;
  stroke-linecap: round;
}
.ladder-dot {
  fill: var(--bg);
  stroke-width: 1.1;
}
.series-label {
  font-size: 10.5px;
  font-weight: 600;
  letter-spacing: 0.01em;
}
.track {
  stroke: var(--line);
  stroke-width: 1;
}
.supply-dot {
  fill: var(--mk-ink);
}

.band-fill.b0 {
  fill: var(--band-0);
}
.band-fill.b1 {
  fill: var(--band-1);
}
.band-fill.b2 {
  fill: var(--band-2);
}
.band-fill.b3 {
  fill: var(--band-3);
}
.band-fill.b4 {
  fill: var(--band-4);
}

.row-label {
  font-size: 10px;
  fill: var(--muted);
}
.row-value {
  font-size: 9.5px;
  fill: var(--text);
  font-variant-numeric: tabular-nums;
}
.row-share {
  fill: var(--faint);
}
.bar-value {
  font-size: 9px;
  fill: var(--muted);
}
.base {
  stroke: var(--line-strong);
  stroke-width: 0.8;
}

.src {
  margin-top: auto;
  padding-top: 9px;
  font-size: 9px;
  letter-spacing: 0.1em;
  text-transform: uppercase;
  color: var(--faint);
  font-family: var(--font-mono);
}

.empty-state {
  padding: 40px 20px;
  text-align: center;
  color: var(--muted);
  font-size: 13px;
}

@media (max-width: 720px) {
  .board-head {
    flex-direction: column;
  }
  .head-actions {
    width: 100%;
    justify-content: space-between;
  }
}
</style>














