import type {
  AccountQueryState,
  FilterCondition,
} from '@/components/accounts/AccountFilterBar.vue'
import type { HotPick } from '@/types/api'

export const ALL_GAMES_KEY = '__all__'
const FILTER_PREFIX = 'glass:account-filters'
const LAST_GAME_KEY = 'glass:current-game'

export function accountFilterKey(game: string): string {
  return `${FILTER_PREFIX}:${game || ALL_GAMES_KEY}`
}

export function loadGameFilters(game: string): AccountQueryState | null {
  return loadAccountQuery(accountFilterKey(game))
}

export function saveGameFilters(game: string, query: AccountQueryState): void {
  saveAccountQuery(accountFilterKey(game), query)
}

export function readLastGame(): string {
  try {
    return (
      localStorage.getItem(LAST_GAME_KEY) ||
      localStorage.getItem('glass:bargain-game') ||
      localStorage.getItem('glass:game-page') ||
      ''
    )
  } catch {
    return ''
  }
}

export function writeLastGame(game: string): void {
  if (!game) return
  try {
    localStorage.setItem(LAST_GAME_KEY, game)
  } catch {
    /* ignore */
  }
}

export function newAccountQuery(game = ''): AccountQueryState {
  return {
    source: '',
    game,
    keyword: '',
    minPrice: '',
    maxPrice: '',
    days: 30,
    hots: [],
    agentExact: true,
    mode: 'all',
    conditions: [],
    sorts: [{ field: 'created_at', dir: 'desc' }],
  }
}

export function loadAccountQuery(storageKey: string): AccountQueryState | null {
  try {
    const raw = localStorage.getItem(storageKey)
    if (!raw) return null
    const saved = JSON.parse(raw) as Partial<AccountQueryState>
    const query = newAccountQuery()
    if (typeof saved.source === 'string') query.source = saved.source
    if (typeof saved.game === 'string') query.game = saved.game
    if (typeof saved.keyword === 'string') query.keyword = saved.keyword
    if (saved.minPrice !== undefined) query.minPrice = String(saved.minPrice)
    if (saved.maxPrice !== undefined) query.maxPrice = String(saved.maxPrice)
    if (typeof saved.days === 'number' && saved.days > 0) query.days = saved.days
    if (Array.isArray(saved.hots)) {
      query.hots = saved.hots
        .filter((h): h is HotPick => Boolean(h) && typeof h.name === 'string' && Boolean(h.name.trim()))
        .map((h) => ({ name: h.name, c: Number(h.c) || 0, r: Number(h.r) || 0 }))
    } else {
      // Migrate the single-select shape saved before hot picks supported multi-select.
      const legacy = saved as Partial<AccountQueryState> & {
        hot?: unknown
        hotC?: unknown
        hotR?: unknown
      }
      if (typeof legacy.hot === 'string' && legacy.hot) {
        query.hots = [
          {
            name: legacy.hot,
            c: typeof legacy.hotC === 'number' ? legacy.hotC : 0,
            r: typeof legacy.hotR === 'number' ? legacy.hotR : 0,
          },
        ]
      }
    }
    if (typeof saved.agentExact === 'boolean') query.agentExact = saved.agentExact
    if (saved.mode === 'any' || saved.mode === 'all') query.mode = saved.mode
    if (Array.isArray(saved.conditions)) {
      query.conditions = (saved.conditions as FilterCondition[]).map((condition, idx) => ({
        ...condition,
        id: idx + 1,
        editIndex: null,
      }))
    }
    if (Array.isArray(saved.sorts) && saved.sorts.length) query.sorts = saved.sorts
    return query
  } catch {
    return null
  }
}

export function saveAccountQuery(storageKey: string, query: AccountQueryState): void {
  try {
    localStorage.setItem(
      storageKey,
      JSON.stringify({
        source: query.source,
        game: query.game,
        keyword: query.keyword,
        minPrice: query.minPrice,
        maxPrice: query.maxPrice,
        days: query.days,
        hots: query.hots,
        agentExact: query.agentExact,
        mode: query.mode,
        conditions: query.conditions.map(({ id: _id, editIndex: _e, ...rest }) => rest),
        sorts: query.sorts,
      }),
    )
  } catch {
    /* ignore quota/privacy errors */
  }
}

/** Serializes the same filter DSL the account explorer sends to `/api/accounts`. */
export function buildAccountFiltersJson(query: AccountQueryState): string {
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

  const isFilled = (condition: FilterCondition) => {
    if (condition.field === 'agent') {
      return Boolean(
        condition.value &&
          typeof condition.value === 'object' &&
          condition.value.agents.length,
      )
    }
    return condition.value !== '' && condition.value !== null && condition.value !== undefined
  }

  const active = query.conditions.filter((condition) => condition.field && isFilled(condition))
  if (active.length) {
    out.mode = query.mode
    out.conditions = active.flatMap<Record<string, unknown>>((condition) => {
      if (condition.field === 'agent' && typeof condition.value === 'object') {
        return condition.value.agents.map((agent) => ({
          field: 'agent',
          op: 'has',
          value: {
            agents: [
              {
                name: agent.name,
                constellation_min: agent.c ?? '',
                refine_min: agent.r ?? '',
              },
            ],
          },
        }))
      }
      return [{ field: condition.field, op: condition.op || '>=', value: condition.value }]
    })
  }
  return Object.keys(out).length ? JSON.stringify(out) : ''
}




