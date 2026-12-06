<script setup lang="ts">
import { computed, defineAsyncComponent, onMounted, reactive, shallowRef, watch } from 'vue'
import type { ChartConfiguration } from 'chart.js'
import AccountFilterBar, {
  type AccountQueryState,
  type FilterCondition,
} from '@/components/accounts/AccountFilterBar.vue'
import TrendAccountsModal from '@/components/game/TrendAccountsModal.vue'
import MarketBoard from '@/components/game/MarketBoard.vue'
import { gameApi } from '@/api'
import {
  loadGameFilters,
  newAccountQuery,
  readLastGame,
  saveGameFilters,
  writeLastGame,
} from '@/composables/accountQuery'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import type { PriceTrendPoint } from '@/types/api'

const ChartCanvas = defineAsyncComponent(
  () => import('@/components/common/ChartCanvas.vue'),
)

const app = useAppStore()
const mappings = useMappingsStore()

const selectedGame = shallowRef('')

const trendQuery = reactive<AccountQueryState>({
  source: '',
  game: '',
  keyword: '',
  minPrice: '',
  maxPrice: '',
  days: 30,
  hots: [],
  agentExact: true,
  mode: 'all',
  conditions: [],
  sorts: [],
})
const trendItems = shallowRef<PriceTrendPoint[]>([])

const palette = computed(() =>
  app.theme === 'light'
    ? {
        text: '#6c6159',
        grid: 'rgba(68, 52, 40, 0.08)',
        gold: '#e14938',
        jade: '#0f8a5f',
        band: 'rgba(15, 138, 95, 0.14)',
      }
    : {
        text: '#a6998e',
        grid: 'rgba(255, 240, 224, 0.08)',
        gold: '#ff6b4a',
        jade: '#34d399',
        band: 'rgba(52, 211, 153, 0.16)',
      },
)

function buildTrendConfig(
  key: 'median' | 'premium',
  label: string,
  color: string,
): ChartConfiguration {
  const items = trendItems.value
  const band = palette.value.jade
  return {
    type: 'line',
    data: {
      labels: items.map((x) => x.day),
      datasets: [
        // P25 is drawn first; P75 fills down to it, so the shaded band is the
        // interquartile range and a single placeholder ask (99,999,999) cannot
        // stretch the y axis.
        {
          label: 'P25',
          data: items.map((x) => x.p25),
          borderColor: band,
          backgroundColor: 'transparent',
          borderWidth: 1,
          pointRadius: 0,
          pointHitRadius: 12,
          tension: 0.3,
        },
        {
          label: 'P75',
          data: items.map((x) => x.p75),
          borderColor: band,
          backgroundColor: palette.value.band,
          fill: '-1',
          borderWidth: 1,
          pointRadius: 0,
          pointHitRadius: 12,
          tension: 0.3,
        },
        {
          label,
          data: items.map((x) => x[key] ?? null),
          borderColor: color,
          backgroundColor: 'transparent',
          tension: 0.3,
          pointRadius: 2.5,
          pointHitRadius: 16,
          borderWidth: 2,
        },
      ],
    },
    options: {
      responsive: true,
      maintainAspectRatio: false,
      plugins: {
        legend: {
          display: true,
          labels: { color: palette.value.text, boxWidth: 8, boxHeight: 8, font: { size: 11 } },
        },
        tooltip: {
          callbacks: {
            afterBody: (rows) => {
              const i = rows[0]?.dataIndex
              const it = i != null ? items[i] : null
              if (!it) return ''
              const parts = [`样本 ${it.n} 个`]
              parts.push(`区间 ¥${Math.round(it.p25)} – ¥${Math.round(it.p75)}`)
              if (it.baseline) parts.push(`同类样本基准 ¥${Math.round(it.baseline)}`)
              return parts.join(' · ')
            },
          },
        },
      },
      scales: {
        x: { grid: { display: false }, ticks: { color: palette.value.text } },
        y: {
          beginAtZero: true,
          grid: { color: palette.value.grid },
          ticks: { color: palette.value.text },
        },
      },
    },
  }
}

function resolveTrendAgent(): {
  agent: string
  constellationMin: number
  refineMin: number
  promotedCondId: number | null
} {
  const hot = trendQuery.hots[0]
  if (hot) {
    return {
      agent: hot.name.split('·')[0].trim(),
      constellationMin: hot.c,
      refineMin: hot.r,
      promotedCondId: null,
    }
  }
  for (const cond of trendQuery.conditions) {
    if (cond.field === 'agent' && cond.value && typeof cond.value === 'object' && cond.value.agents.length) {
      const first = cond.value.agents[0]
      return {
        agent: first.name.split('·')[0].trim(),
        constellationMin: Number(first.c || 0),
        refineMin: Number(first.r || 0),
        promotedCondId: cond.id,
      }
    }
  }
  return { agent: '', constellationMin: 0, refineMin: 0, promotedCondId: null }
}

function buildTrendFiltersJson(promotedCondId: number | null): string {
  const out: Record<string, unknown> = {}
  if (trendQuery.days > 0) out.first_seen_days = trendQuery.days
  const isFilled = (c: FilterCondition) => {
    if (c.field === 'agent') {
      return Boolean(c.value && typeof c.value === 'object' && c.value.agents.length)
    }
    return c.value !== '' && c.value !== null && c.value !== undefined
  }
  const active = trendQuery.conditions.filter((c) => c.field && isFilled(c))
  const mapped = active.flatMap<Record<string, unknown>>((c) => {
    if (c.field === 'agent' && typeof c.value === 'object') {
      const entries = c.id === promotedCondId ? c.value.agents.slice(1) : c.value.agents
      return entries.map((a) => ({
        field: 'agent',
        op: 'has',
        value: {
          agents: [{ name: a.name, constellation_min: a.c ?? '', refine_min: a.r ?? '' }],
          exact: trendQuery.agentExact,
        },
      }))
    }
    return [{ field: c.field, op: c.op || '>=', value: c.value }]
  })
  if (mapped.length) {
    out.mode = trendQuery.mode
    out.conditions = mapped
  }
  if (trendQuery.hots.length) {
    mapped.push({
      field: 'agent',
      op: 'has',
      value: {
        agents: trendQuery.hots.map((hot) => ({
          name: hot.name,
          constellation_min: hot.c,
          refine_min: hot.r,
        })),
        exact: trendQuery.agentExact,
        // Ticking another hot chip must narrow the trend, not widen it.
        mode: 'all',
      },
    })
    out.mode = 'all'
    out.conditions = mapped
  }
  return Object.keys(out).length ? JSON.stringify(out) : ''
}

function persistTrendFilters(game: string): void {
  if (!game) return
  saveGameFilters(game, trendQuery)
  writeLastGame(game)
}

function loadTrendFilters(game: string): void {
  const saved = loadGameFilters(game)
  Object.assign(trendQuery, saved ?? newAccountQuery(game))
  trendQuery.agentExact = saved?.agentExact ?? true
  trendQuery.game = game
}

function resetTrendFilters(): void {
  trendQuery.source = ''
  trendQuery.keyword = ''
  trendQuery.minPrice = ''
  trendQuery.maxPrice = ''
  trendQuery.days = 30
  trendQuery.hots = []
  trendQuery.agentExact = true
  trendQuery.mode = 'all'
  trendQuery.conditions = []
  persistTrendFilters(selectedGame.value)
  void loadTrends()
}

const trendAccountsOpen = shallowRef(false)
const trendAccountsDay = shallowRef('')
const trendAccountsFilters = shallowRef('')

function buildTrendAccountFilters(day: string): string {
  const { agent, constellationMin, refineMin, promotedCondId } = resolveTrendAgent()
  const base = buildTrendFiltersJson(promotedCondId)
  const out: { conditions?: unknown[]; mode?: string; first_seen_day?: string } = base
    ? JSON.parse(base)
    : {}
  // Hot picks are already folded into `base` as one OR condition; only a promoted
  // custom agent condition needs the extra single-agent clause.
  if (agent && !trendQuery.hots.length) {
    out.conditions = [
      ...(out.conditions ?? []),
      {
        field: 'agent',
        op: 'has',
        value: {
          agents: [{ name: agent, constellation_min: constellationMin, refine_min: refineMin }],
          exact: trendQuery.agentExact,
        },
      },
    ]
    out.mode = out.mode || 'all'
  }
  out.first_seen_day = day
  return JSON.stringify(out)
}

function openTrendAccounts(day: string): void {
  trendAccountsDay.value = day
  trendAccountsFilters.value = buildTrendAccountFilters(day)
  trendAccountsOpen.value = true
}

const accountTrendConfig = computed<ChartConfiguration>(() => {
  if (!trendItems.value.length) {
    return {
      type: 'line',
      data: { labels: [], datasets: [] },
      options: { responsive: true, maintainAspectRatio: false },
    }
  }
  const config = buildTrendConfig('median', '中位价', palette.value.gold)
  config.options = {
    ...config.options,
    interaction: { mode: 'index', intersect: false },
    onClick: (_event, elements) => {
      const index = elements[0]?.index
      if (index == null) return
      const point = trendItems.value[index]
      if (point) openTrendAccounts(point.day)
    },
  }
  return config
})

async function loadTrends(): Promise<void> {
  const { promotedCondId } = resolveTrendAgent()
  const filters = buildTrendFiltersJson(promotedCondId)
  try {
    const res = await gameApi.priceTrend(selectedGame.value, {
      days: trendQuery.days,
      source: trendQuery.source || undefined,
      keyword: trendQuery.keyword.trim() || undefined,
      minPrice: trendQuery.minPrice,
      maxPrice: trendQuery.maxPrice,
      filters: filters || undefined,
    })
    trendItems.value = res.items || []
  } catch (e) {
    app.notify(`加载趋势失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  }
}

async function loadAll(): Promise<void> {
  if (!selectedGame.value) return
  loadTrendFilters(selectedGame.value)
  await loadTrends()
}

function onTrendSearch(): void {
  persistTrendFilters(selectedGame.value)
  void loadTrends()
}

function selectGame(game: string): void {
  selectedGame.value = game
  app.bargainGame = game
  writeLastGame(game)
  try {
    localStorage.setItem('glass:game-page', game)
  } catch {
    /* ignore */
  }
}

watch(selectedGame, () => {
  void loadAll()
})

onMounted(async () => {
  await mappings.ensureLoaded()
  const list = mappings.gameNames
  let saved = ''
  const last = readLastGame()
  if (last && list.includes(last)) {
    saved = last
  } else {
    try {
      saved = localStorage.getItem('glass:game-page') || ''
    } catch {
      /* ignore */
    }
  }
  selectedGame.value =
    saved && list.includes(saved) ? saved : list[0]
  app.bargainGame = selectedGame.value
  writeLastGame(selectedGame.value)
})
</script>

<template>
  <section class="page">
    <div class="hero hero-split">
      <div>
        <h1>游戏分析</h1>
        <p>中位挂牌价走势与市场流动性</p>
      </div>
      <div class="hero-actions">
        <button type="button" class="btn-primary" @click="app.goToBargains(selectedGame)">
          查看捡漏榜 ↗
        </button>
      </div>
    </div>

    <div class="chips section-gap" role="tablist" aria-label="选择游戏">
      <button
        v-for="game in mappings.gameNames"
        :key="game"
        type="button"
        role="tab"
        class="chip"
        :class="{ active: selectedGame === game }"
        :aria-selected="selectedGame === game"
        @click="selectGame(game)"
      >
        {{ game }}
      </button>
    </div>

    <TrendAccountsModal
      :open="trendAccountsOpen"
      :game="selectedGame"
      :day="trendAccountsDay"
      :filters="trendAccountsFilters"
      @close="trendAccountsOpen = false"
    />

    <div class="section-gap">
      <AccountFilterBar
        :query="trendQuery"
        :trend-mode="true"
        @search="onTrendSearch"
        @reset="resetTrendFilters"
      />
    </div>

    <div class="game-grid section-gap">
      <div class="card span-2-card">
        <div class="section-title">
          <span>账号价格趋势</span>
          <span class="sub">
            当前筛选条件下的每日 P25–P75 区间与中位挂牌价 · 悬停查看样本量与区间
          </span>
        </div>
        <ChartCanvas :config="accountTrendConfig" :height="250" />
      </div>
    </div>

    <MarketBoard :game="selectedGame" :days="30" />
  </section>
</template>

<style scoped>
.section-gap {
  margin-bottom: 14px;
}
.right-btn {
  margin-left: auto;
}
.span-2-card {
  grid-column: 1 / -1;
}
.game-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 14px;
}
@media (max-width: 900px) {
  .game-grid {
    grid-template-columns: 1fr;
  }
}
.sub-note {
  margin-top: 6px;
  font-size: 12px;
}
</style>











