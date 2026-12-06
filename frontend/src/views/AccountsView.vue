<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, shallowRef, watch } from 'vue'
import AccountFilterBar, {
  type AccountQueryState,
  type FilterCondition,
} from '@/components/accounts/AccountFilterBar.vue'
import AccountCard from '@/components/accounts/AccountCard.vue'
import PaginationBar from '@/components/accounts/PaginationBar.vue'
import { accountsApi } from '@/api'
import {
  loadGameFilters,
  newAccountQuery,
  readLastGame,
  saveGameFilters,
  writeLastGame,
} from '@/composables/accountQuery'
import { useAppStore } from '@/stores/app'
import { useAuthStore } from '@/stores/auth'
import { useMappingsStore } from '@/stores/mappings'
import type { AccountItem } from '@/types/api'

const props = withDefaults(
  defineProps<{
    favoritesOnly?: boolean
  }>(),
  {
    favoritesOnly: false,
  },
)

const app = useAppStore()
const auth = useAuthStore()
const mappings = useMappingsStore()

const STORAGE_KEY = 'glass:view:accounts'
const ACCOUNT_GAME_KEY = 'glass:accounts-game'

const query = reactive<AccountQueryState>({
  source: '',
  game: '',
  keyword: '',
  minPrice: '',
  maxPrice: '',
  days: 30,
  hots: [],
  agentExact: false,
  mode: 'all',
  conditions: [],
  sorts: [{ field: 'created_at', dir: 'desc' }],
})

const page = shallowRef(1)
const pageSize = 20
const items = shallowRef<AccountItem[]>([])
const total = shallowRef(0)
const loading = shallowRef(false)
let abortCtrl: AbortController | null = null

const wantedAgents = computed(() => [
  ...query.hots.map((hot) => hot.name),
  ...query.conditions
    .filter((c) => c.field === 'agent' && c.value && typeof c.value === 'object')
    .flatMap((c) => (c.value as { agents: Array<{ name: string }> }).agents.map((a) => a.name)),
])

const sortSummaryText = computed(() => {
  const rows = query.sorts.filter((r) => r.field)
  if (!rows.length) return ''
  const extra: Record<string, string> = { price: '价格', created_at: '采集时间', value_ratio: '性价比' }
  const opts = mappings.dimOptionsFor(query.game)
  const label = (k: string) => opts.find((o) => o.key === k)?.label || extra[k] || k
  return ' · 排序：' + rows.map((r) => `${label(r.field)} ${r.dir === 'asc' ? '↑' : '↓'}`).join(' › ')
})

function savedAccountGame(): string | null {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return null
    const saved = JSON.parse(raw) as { game?: unknown }
    return typeof saved.game === 'string' ? saved.game : null
  } catch {
    return null
  }
}

function initialGame(): string {
  let accountPref: string | null = null
  try {
    accountPref = localStorage.getItem(ACCOUNT_GAME_KEY)
  } catch {
    /* ignore */
  }
  if (accountPref === '__all__' || accountPref === '') return ''
  const last = readLastGame()
  if (last && mappings.gameNames.includes(last)) return last
  if (accountPref && mappings.gameNames.includes(accountPref)) return accountPref
  const legacy = savedAccountGame()
  if (legacy !== null) {
    if (!legacy) return ''
    if (mappings.gameNames.includes(legacy)) return legacy
  }
  return ''
}

function applyGameState(game: string): void {
  const saved = loadGameFilters(game)
  Object.assign(query, saved ?? newAccountQuery(game))
  query.game = game
  if (!auth.isVipOrAdmin) {
    query.sorts = query.sorts.filter((row) => row.field !== 'value_ratio')
  }
  app.bargainGame = game
}

function persistState(): void {
  if (props.favoritesOnly) return
  saveGameFilters(query.game, query)
  if (query.game) writeLastGame(query.game)
}

function switchGame(game: string): void {
  if (game === query.game) return
  if (!props.favoritesOnly) persistState()
  applyGameState(game)
  page.value = 1
  if (!props.favoritesOnly) {
    try {
      localStorage.setItem(ACCOUNT_GAME_KEY, game || '__all__')
    } catch {
      /* ignore */
    }
    if (game) writeLastGame(game)
  }
  void fetchAccounts()
}

function buildFiltersJson(): string {
  const out: Record<string, unknown> = {}
  if (query.days > 0) out.first_seen_days = query.days
  if (query.hots.length) {
    out.agent = {
      agents: query.hots.map((hot) => ({
        name: hot.name,
        constellation_min: hot.c,
        refine_min: hot.r,
      })),
      // Ticking another hot chip must narrow the result set, not widen it.
      mode: 'all',
    }
  }

  const isFilled = (c: FilterCondition) => {
    if (c.field === 'agent') {
      return Boolean(c.value && typeof c.value === 'object' && c.value.agents.length)
    }
    return c.value !== '' && c.value !== null && c.value !== undefined
  }

  const active = query.conditions.filter((c) => c.field && isFilled(c))
  if (active.length) {
    out.mode = query.mode
    out.conditions = active.flatMap<Record<string, unknown>>((c) => {
      if (c.field === 'agent' && typeof c.value === 'object') {
        return c.value.agents.map((a) => ({
          field: 'agent',
          op: 'has',
          value: {
            agents: [{ name: a.name, constellation_min: a.c ?? '', refine_min: a.r ?? '' }],
          },
        }))
      }
      return [{ field: c.field, op: c.op || '>=', value: c.value }]
    })
  }
  return Object.keys(out).length ? JSON.stringify(out) : ''
}

async function fetchAccounts(): Promise<void> {
  abortCtrl?.abort()
  const ctrl = new AbortController()
  abortCtrl = ctrl
  loading.value = true

  try {
    const params = new URLSearchParams({ page: String(page.value), size: String(pageSize) })
    if (query.source) params.set('source', query.source)
    if (props.favoritesOnly) params.set('favorite', '1')
    if (query.game) params.set('game_name', query.game)
    if (query.keyword.trim()) params.set('keyword', query.keyword.trim())
    if (query.minPrice !== '') params.set('min_price', String(query.minPrice))
    if (query.maxPrice !== '') params.set('max_price', String(query.maxPrice))

    const sortParam = query.sorts
      .filter((r) => r.field && (auth.isVipOrAdmin || r.field !== 'value_ratio'))
      .map((r) => `${r.field}_${r.dir || 'desc'}`)
      .join(',')
    if (sortParam) params.set('sort', sortParam)

    const filters = buildFiltersJson()
    if (filters) params.set('filters', filters)

    const res = await accountsApi.list(params, ctrl.signal)
    if (ctrl.signal.aborted) return
    items.value = res.items || []
    total.value = res.total || 0
  } catch (e) {
    if (e instanceof Error && e.name === 'AbortError') return
    app.notify(`加载账号失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  } finally {
    if (abortCtrl === ctrl) loading.value = false
  }
}

function onSearch(): void {
  persistState()
  page.value = 1
  void fetchAccounts()
}

function onReset(): void {
  query.source = ''
  query.keyword = ''
  query.minPrice = ''
  query.maxPrice = ''
  query.days = 30
  query.hots = []
  query.mode = 'all'
  query.conditions = []
  query.sorts = [{ field: 'created_at', dir: 'desc' }]
  persistState()
  page.value = 1
  void fetchAccounts()
}

function onPageChange(nextPage: number): void {
  page.value = nextPage
  window.scrollTo({ top: 0, behavior: 'smooth' })
  void fetchAccounts()
}

async function onToggleFavorite(account: AccountItem): Promise<void> {
  const next = !account.favorite
  try {
    await accountsApi.favorite(account.id, next)
    app.notify(next ? '已加入收藏' : '已取消收藏', 'ok', 1500)
    await fetchAccounts()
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

watch(
  () => props.favoritesOnly,
  (favoritesOnly) => {
    if (!favoritesOnly) applyGameState(initialGame())
    page.value = 1
    void fetchAccounts()
  },
)

onMounted(async () => {
  await mappings.ensureLoaded()
  if (!props.favoritesOnly) applyGameState(initialGame())
  await fetchAccounts()
})

onUnmounted(() => {
  abortCtrl?.abort()
})
</script>

<template>
  <section class="page">
    <div class="hero hero-split">
      <div>
        <h1>{{ props.favoritesOnly ? '我的收藏' : '账号探索' }}</h1>
        <p>
          {{
            props.favoritesOnly
              ? '追踪重点关注的在售与降价账号'
              : '跨平台实时汇总，支持属性、标签与参考价检索'
          }}
        </p>
      </div>
      <div class="hero-actions">
        <span class="faint mono count-text">
          {{ props.favoritesOnly ? '收藏' : '共' }} {{ total.toLocaleString('zh-CN') }} 条{{ sortSummaryText }}
        </span>
        <span v-if="loading" class="pill blue">加载中…</span>
      </div>
    </div>

    <AccountFilterBar
      :query="query"
      managed-game
      @select-game="switchGame"
      @search="onSearch"
      @reset="onReset"
    />

    <div v-if="loading && !items.length" class="acct-list">
      <div v-for="i in 6" :key="i" class="skeleton" style="height: 108px" />
    </div>

    <div v-else-if="!items.length" class="empty-state">
      {{ props.favoritesOnly ? '还没有收藏任何账号' : '没有匹配的账号' }}
    </div>

    <div v-else class="acct-list">
      <AccountCard
        v-for="acct in items"
        :key="acct.id"
        :account="acct"
        :wanted-agents="wantedAgents"
        :is-vip-or-admin="auth.isVipOrAdmin"
        @toggle-favorite="onToggleFavorite"
        @explain="onExplain"
      />
    </div>

    <PaginationBar :page="page" :total="total" :size="pageSize" @change="onPageChange" />
  </section>
</template>

<style scoped>
.count-text {
  font-size: 13px;
}
.acct-list {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px;
}
@media (max-width: 900px) {
  .acct-list {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>





