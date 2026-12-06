<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, shallowRef, watch } from 'vue'
import AccountFilterBar, {
  type AccountQueryState,
} from '@/components/accounts/AccountFilterBar.vue'
import IosSegmented from '@/components/common/IosSegmented.vue'
import BargainPodiumCard from '@/components/bargains/BargainPodiumCard.vue'
import BargainDeckRow from '@/components/bargains/BargainDeckRow.vue'
import { accountsApi, bargainsApi } from '@/api'
import {
  buildAccountFiltersJson,
  loadGameFilters,
  newAccountQuery,
  readLastGame,
  saveGameFilters,
  writeLastGame,
} from '@/composables/accountQuery'
import { useAppStore } from '@/stores/app'
import { useAuthStore } from '@/stores/auth'
import { useMappingsStore } from '@/stores/mappings'
import type { BargainItem, BargainsResponse } from '@/types/api'
import { fmtMoney, fmtSignedMoney, GAME_DOT_COLORS } from '@/utils/format'

const app = useAppStore()
const auth = useAuthStore()
const mappings = useMappingsStore()

const CONTROLS_KEY = 'glass:bargain-controls'

const SORT_OPTIONS = [
  { value: 'composite', label: '综合赚头' },
  { value: 'profit', label: '净赚最多' },
  { value: 'roi', label: '升值率' },
] as const

const MIN_PRICE_OPTIONS = [
  { val: 200, label: '¥200+' },
  { val: 300, label: '¥300+' },
  { val: 500, label: '¥500+' },
  { val: 1000, label: '¥1k+' },
  { val: 2000, label: '¥2k+' },
] as const

const selectedGame = shallowRef('')
const sortBy = shallowRef<'composite' | 'profit' | 'roi'>('composite')
const includeRisky = shallowRef(false)
const query = reactive<AccountQueryState>(newAccountQuery())
query.minPrice = '200'

const hasActiveFilters = computed(
  () =>
    Boolean(query.source) ||
    Boolean(query.keyword.trim()) ||
    Boolean(query.maxPrice) ||
    Boolean(buildAccountFiltersJson(query)),
)

const loading = shallowRef(false)
const errMsg = shallowRef('')
const elapsedText = shallowRef('')
const payload = shallowRef<BargainsResponse | null>(null)

const cache = new Map<string, { ts: number; data: BargainsResponse }>()
let abortCtrl: AbortController | null = null

const items = computed(() => payload.value?.items || [])
const podiumItems = computed(() => items.value.slice(0, 3))
const deckItems = computed(() => items.value.slice(3))

const kpis = computed(() => {
  const list = items.value
  if (!list.length) {
    return {
      maxNet: '—',
      topRoi: '—',
      topSub: '买入价 → 公允出手价',
      strongCnt: '0',
      pool: String(payload.value?.sample_pool ?? 0),
    }
  }
  const maxNetVal = Math.max(...list.map((x) => Number(x.net_profit ?? x.saving ?? 0)))
  const top = list[0]
  const strong = list.filter((x) => x.is_bargain).length
  return {
    maxNet: fmtSignedMoney(maxNetVal),
    topRoi: `${top.roi_pct >= 0 ? '+' : ''}${Math.round(top.roi_pct)}%`,
    topSub: `买 ${fmtMoney(top.price)} → 估出 ${fmtMoney(top.fair_p50)}`,
    strongCnt: `${strong} / ${list.length}`,
    pool: Number(payload.value?.sample_pool || 0).toLocaleString('zh-CN'),
  }
})

const showVipLock = computed(() => {
  if (auth.isVipOrAdmin || !payload.value) return false
  return Number(payload.value.locked_count || 0) > 0 || Boolean(payload.value.preview_limit)
})

const vipLockTitle = computed(() => {
  const locked = Number(payload.value?.locked_count || 0)
  return locked > 0
    ? `还有 ${locked} 个高盈利顺位已锁定（普通成员仅限 TOP 5 预览）`
    : '普通成员当前为 TOP 5 预览权限'
})

function initGame(): void {
  const list = mappings.gameNames
  let game = ''
  if (app.bargainGame && list.includes(app.bargainGame)) {
    game = app.bargainGame
  } else {
    const last = readLastGame()
    if (last && list.includes(last)) {
      game = last
    } else {
      try {
        const saved = localStorage.getItem('glass:bargain-game')
        if (saved && list.includes(saved)) game = saved
      } catch {
        /* ignore */
      }
    }
  }
  if (!game) game = list[0] || ''
  selectedGame.value = game
  app.bargainGame = game
  writeLastGame(game)
  loadStateForGame(game)
}

function persistControls(): void {
  try {
    localStorage.setItem(
      CONTROLS_KEY,
      JSON.stringify({ sortBy: sortBy.value, includeRisky: includeRisky.value }),
    )
  } catch {
    /* ignore */
  }
}

function persistState(): void {
  if (!selectedGame.value) return
  saveGameFilters(selectedGame.value, query)
  writeLastGame(selectedGame.value)
  persistControls()
}

function loadControls(): void {
  try {
    const raw = localStorage.getItem(CONTROLS_KEY)
    if (raw) {
      const controls = JSON.parse(raw) as { sortBy?: string; includeRisky?: boolean }
      if (controls.sortBy === 'profit' || controls.sortBy === 'roi' || controls.sortBy === 'composite') {
        sortBy.value = controls.sortBy
      }
      if (typeof controls.includeRisky === 'boolean') includeRisky.value = controls.includeRisky
    }
  } catch {
    /* ignore */
  }
}

function loadStateForGame(game: string): void {
  const saved = loadGameFilters(game)
  if (saved) {
    Object.assign(query, saved)
  } else {
    const defaults = newAccountQuery(game)
    defaults.minPrice = '200'
    Object.assign(query, defaults)
  }
  query.game = game
}

async function fetchBargains(forceRefresh = false): Promise<void> {
  if (!selectedGame.value) return
  persistControls()
  const filters = buildAccountFiltersJson(query)
  const minPrice = Number(query.minPrice)
  const key = JSON.stringify({
    game: selectedGame.value,
    minPrice: query.minPrice,
    maxPrice: query.maxPrice,
    source: query.source,
    keyword: query.keyword,
    filters,
    includeRisky: includeRisky.value,
    sortBy: sortBy.value,
  })
  if (forceRefresh) {
    cache.clear()
  } else {
    const hit = cache.get(key)
    if (hit && Date.now() - hit.ts < 60_000) {
      payload.value = hit.data
      elapsedText.value = '缓存 0ms'
      errMsg.value = ''
      return
    }
  }

  abortCtrl?.abort()
  const ctrl = new AbortController()
  abortCtrl = ctrl

  loading.value = true
  errMsg.value = ''
  const t0 = performance.now()
  try {
    const data = await bargainsApi.list(
      selectedGame.value,
      {
        minPrice: Number.isFinite(minPrice) ? minPrice : 0,
        maxPrice: query.maxPrice || undefined,
        source: query.source || undefined,
        keyword: query.keyword.trim() || undefined,
        filters: filters || undefined,
        includeRisky: includeRisky.value,
        sortBy: sortBy.value,
        refresh: forceRefresh,
      },
      ctrl.signal,
    )
    if (ctrl.signal.aborted) return
    payload.value = data
    elapsedText.value = `${Math.max(1, Math.round(performance.now() - t0))}ms`
    cache.set(key, { ts: Date.now(), data })
  } catch (e) {
    if (e instanceof Error && e.name === 'AbortError') return
    errMsg.value = `加载失败：${e instanceof Error ? e.message : String(e)}`
  } finally {
    if (abortCtrl === ctrl) loading.value = false
  }
}

function onFilterSearch(): void {
  persistState()
  void fetchBargains()
}

function setMinPrice(value: number): void {
  query.minPrice = String(value)
  persistState()
  void fetchBargains()
}

function onResetFilters(): void {
  query.source = ''
  query.keyword = ''
  query.minPrice = '200'
  query.maxPrice = ''
  query.days = 30
  query.hots = []
  query.mode = 'all'
  query.conditions = []
  persistState()
  void fetchBargains()
}

function selectGame(game: string): void {
  if (game === selectedGame.value) return
  persistState()
  selectedGame.value = game
  app.bargainGame = game
  writeLastGame(game)
  loadStateForGame(game)
  try {
    localStorage.setItem('glass:bargain-game', game)
  } catch {
    /* ignore */
  }
}

async function onToggleFavorite(item: BargainItem): Promise<void> {
  const next = !item.favorite
  try {
    await accountsApi.favorite(item.id, next)
    item.favorite = next
    app.notify(next ? '已加入收藏' : '已取消收藏', 'ok', 1600)
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '操作失败', 'err')
  }
}

function onExplain(accountId: number): void {
  if (!auth.isVipOrAdmin) {
    app.openValuationVipRequired()
    return
  }
  app.openValuation(accountId)
}

watch([selectedGame, sortBy, includeRisky], () => {
  void fetchBargains()
})

watch(
  () => app.bargainGame,
  (g) => {
    if (g && g !== selectedGame.value && mappings.gameNames.includes(g)) {
      persistState()
      selectedGame.value = g
      writeLastGame(g)
      loadStateForGame(g)
    }
  },
)

onMounted(async () => {
  await mappings.ensureLoaded()
  loadControls()
  initGame()
})

onUnmounted(() => {
  persistControls()
  abortCtrl?.abort()
})
</script>

<template>
  <section class="page">
    <div class="hero hero-split">
      <div>
        <h1>捡漏榜</h1>
        <p>基于示例估值公式与区间校准，测算净赚与升值率（已扣 8% 卖出手续费）</p>
      </div>
      <div class="hero-actions">
        <span
          class="engine-pill"
          :class="{ fallback: !payload?.engine }"
        >
          {{ payload?.model_note || payload?.engine || '估值引擎加载中…' }}
        </span>
        <button type="button" class="chip" :disabled="loading" @click="fetchBargains(true)">
          {{ loading ? '刷新中…' : '刷新' }}
        </button>
      </div>
    </div>

    <div class="game-ribbon" role="tablist" aria-label="选择游戏">
      <button
        v-for="game in mappings.gameNames"
        :key="game"
        type="button"
        role="tab"
        class="ribbon-btn"
        :class="{ active: selectedGame === game }"
        :aria-selected="selectedGame === game"
        @click="selectGame(game)"
      >
        <i class="game-dot" :style="{ background: GAME_DOT_COLORS[game] || 'var(--accent)' }" />
        <span>{{ game }}</span>
      </button>
    </div>

    <AccountFilterBar
      :query="query"
      trend-mode
      @search="onFilterSearch"
      @reset="onResetFilters"
    />

    <div class="bargain-controls">
      <IosSegmented v-model="sortBy" :options="SORT_OPTIONS" size="sm" aria-label="排序方式" />

      <div class="chips">
        <button
          v-for="opt in MIN_PRICE_OPTIONS"
          :key="opt.val"
          type="button"
          class="chip mini-chip mono"
          :class="{ active: Number(query.minPrice) === opt.val }"
          @click="setMinPrice(opt.val)"
        >
          {{ opt.label }}
        </button>
      </div>

      <label class="risk-toggle">
        <input v-model="includeRisky" type="checkbox" />
        <span>含渠道 / 无换绑码</span>
      </label>

      <span v-if="payload" class="pool-info faint mono">
        样本 {{ payload.sample_pool }} · TOP {{ items.length }} · {{ elapsedText }}
      </span>
    </div>

    <div class="kpi-grid">
      <div class="card tight kpi-card">
        <div class="stat-label">单号最高净赚</div>
        <div class="stat-value tnum text-jade">{{ kpis.maxNet }}</div>
        <div class="stat-sub">已扣 8% 卖出手续费</div>
      </div>
      <div class="card tight kpi-card">
        <div class="stat-label">榜首升值率</div>
        <div class="stat-value tnum text-cyan">{{ kpis.topRoi }}</div>
        <div class="stat-sub">{{ kpis.topSub }}</div>
      </div>
      <div class="card tight kpi-card">
        <div class="stat-label">P25 急出稳赚</div>
        <div class="stat-value tnum">{{ kpis.strongCnt }}</div>
        <div class="stat-sub">按 P25 底价仍净赚</div>
      </div>
      <div class="card tight kpi-card">
        <div class="stat-label">扫描样本池</div>
        <div class="stat-value tnum">{{ kpis.pool }}</div>
        <div class="stat-sub">同游戏有效在售详情</div>
      </div>
    </div>

    <div v-if="loading" class="podium-grid">
      <div class="skeleton" style="height: 240px" />
      <div class="skeleton" style="height: 240px" />
      <div class="skeleton" style="height: 240px" />
    </div>

    <div v-else-if="errMsg" class="empty-state">{{ errMsg }}</div>

    <div v-else-if="!items.length" class="empty-state">
      {{
        hasActiveFilters
          ? '没有符合筛选条件的捡漏账号，试试放宽价格或标签条件'
          : '该游戏暂无足够已解析样本，请先开启详情抓取或调低起价门槛'
      }}
    </div>

    <template v-else>
      <div class="podium-grid">
        <BargainPodiumCard
          v-for="item in podiumItems"
          :key="item.id"
          :item="item"
          :is-vip-or-admin="auth.isVipOrAdmin"
          @toggle-favorite="onToggleFavorite"
          @explain="onExplain"
        />
      </div>

      <div v-if="deckItems.length" class="bargain-deck card">
        <BargainDeckRow
          v-for="item in deckItems"
          :key="item.id"
          :item="item"
          :is-vip-or-admin="auth.isVipOrAdmin"
          @toggle-favorite="onToggleFavorite"
          @explain="onExplain"
        />
      </div>
    </template>

    <div v-if="showVipLock" class="vip-lock-card card">
      <div class="vip-lock-badge">VIP</div>
      <div>
        <strong>{{ vipLockTitle }}</strong>
        <p class="muted vip-lock-desc">
          其余顺位（#06 ~ #20）、单号模块价值拆解与价格趋势仅对 VIP 会员及管理员开放。
        </p>
      </div>
    </div>
  </section>
</template>

<style scoped>
.game-ribbon {
  display: flex;
  align-items: center;
  gap: 8px;
  overflow-x: auto;
  scrollbar-width: none;
  padding-bottom: 2px;
  margin-bottom: 12px;
}
.game-ribbon::-webkit-scrollbar {
  display: none;
}
.ribbon-btn {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  height: 36px;
  padding: 0 15px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--muted);
  font-size: 13px;
  font-weight: 600;
  white-space: nowrap;
  cursor: pointer;
  box-shadow: var(--shadow-sm);
  transition: transform 150ms var(--spring-press), border-color 160ms var(--ease),
    background-color 160ms var(--ease), color 160ms var(--ease);
}
.ribbon-btn:hover {
  color: var(--text);
  border-color: var(--line-strong);
}
.ribbon-btn:active {
  transform: scale(0.96);
}
.ribbon-btn.active {
  border-color: transparent;
  background: var(--text);
  color: var(--surface);
}
.game-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
}

.bargain-controls {
  display: flex;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
  margin-bottom: 16px;
}
.mini-chip {
  height: 30px;
  padding: 0 11px;
  font-size: 12px;
}
.risk-toggle {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12.5px;
  color: var(--muted);
  cursor: pointer;
  user-select: none;
}
.risk-toggle input {
  accent-color: var(--accent);
}
.pool-info {
  margin-left: auto;
  font-size: 12px;
}
.podium-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 14px;
  margin-bottom: 16px;
}
@media (max-width: 1020px) {
  .podium-grid {
    grid-template-columns: 1fr;
  }
}
.bargain-deck {
  padding: 6px 8px;
  display: flex;
  flex-direction: column;
}
.vip-lock-card {
  display: flex;
  align-items: center;
  gap: 16px;
  margin-top: 16px;
}
.vip-lock-badge {
  flex: none;
  width: 44px;
  height: 44px;
  border-radius: 14px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-weight: 700;
  font-size: 13px;
  background: var(--gold-soft);
  color: var(--gold);
}
.vip-lock-desc {
  margin: 4px 0 0;
  font-size: 12.5px;
}
</style>
