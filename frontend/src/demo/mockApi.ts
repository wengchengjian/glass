// Static demo API for the GitHub Pages build.
//
// The application code is unchanged: this module replaces `window.fetch` so every
// `/api/*` call is served from the synthetic data in `mockData.ts`. Mutations
// return plausible acknowledgements; nothing leaves the browser.

import {
  DEMO_GAME,
  accounts,
  adaptiveStatus,
  adminInvites,
  adminUsers,
  auditEvents,
  autoscale,
  backups,
  bargainItem,
  clusterUpdates,
  comparablesFor,
  crawlSources,
  crawlTargets,
  credentialStatus,
  diagnostics,
  hosts,
  liveConfig,
  mappings,
  marketOverview,
  nodes,
  overview,
  patrol,
  performance,
  priceTrend,
  proxyPool,
  releaseLatest,
  schedulerMetrics,
  settings,
  taskDetail,
  tasks,
  valuationFor,
  type DemoAccount,
} from './mockData'

const FAVORITES_KEY = 'glass:demo:favorites'
const DEMO_USER = {
  id: 1,
  username: 'demo',
  display_name: 'Demo Admin',
  role: 'admin',
  is_active: true,
  totp_enabled: true,
}

let favorites = loadFavorites()

function loadFavorites(): Set<number> {
  try {
    const raw = localStorage.getItem(FAVORITES_KEY)
    return new Set(raw ? (JSON.parse(raw) as number[]) : [])
  } catch {
    return new Set()
  }
}

function persistFavorites(): void {
  try {
    localStorage.setItem(FAVORITES_KEY, JSON.stringify([...favorites]))
  } catch {
    /* ignore quota/privacy errors */
  }
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

function bodyJson(init?: RequestInit): Record<string, unknown> {
  if (!init?.body || typeof init.body !== 'string') return {}
  try {
    return JSON.parse(init.body) as Record<string, unknown>
  } catch {
    return {}
  }
}

function accountJson(account: DemoAccount): Record<string, unknown> {
  return { ...account, favorite: favorites.has(account.id) }
}

function accountList(params: URLSearchParams): Record<string, unknown> {
  let items = accounts.map(accountJson)
  const source = params.get('source')
  if (source) items = items.filter((item) => item.source === source)
  const keyword = params.get('keyword')?.trim().toLowerCase()
  if (keyword) {
    items = items.filter((item) => String(item.title).toLowerCase().includes(keyword))
  }
  const minPrice = Number(params.get('min_price') ?? '')
  if (Number.isFinite(minPrice) && params.get('min_price')) {
    items = items.filter((item) => Number(item.price) >= minPrice)
  }
  const maxPrice = Number(params.get('max_price') ?? '')
  if (Number.isFinite(maxPrice) && params.get('max_price')) {
    items = items.filter((item) => Number(item.price) <= maxPrice)
  }
  if (params.get('favorite') === '1') {
    items = items.filter((item) => item.favorite === true)
  }
  const filters = params.get('filters')
  if (filters) {
    try {
      const parsed = JSON.parse(filters) as Record<string, unknown>
      items = items.filter((item) => matchesFilters(item as unknown as DemoAccount, parsed))
    } catch {
      /* ignore malformed demo filters */
    }
  }
  const sort = params.get('sort') || 'created_at_desc'
  const first = sort.split(',')[0] ?? 'created_at_desc'
  const ratio = (item: Record<string, unknown>) => {
    const value = valuationFor(item as unknown as DemoAccount)
    return Number(value.value_ratio)
  }
  items.sort((left, right) => {
    switch (first) {
      case 'price_asc':
        return Number(left.price) - Number(right.price)
      case 'price_desc':
        return Number(right.price) - Number(left.price)
      case 'value_ratio_desc':
        return ratio(right) - ratio(left)
      case 'score_desc':
        return ratio(right) - ratio(left)
      default:
        return String(right.created_at).localeCompare(String(left.created_at))
    }
  })
  const page = Math.max(1, Number(params.get('page') ?? '1') || 1)
  const size = Math.min(100, Math.max(1, Number(params.get('size') ?? '20') || 20))
  return {
    items: items.slice((page - 1) * size, page * size),
    total: items.length,
    page,
    size,
  }
}

function matchesFilters(account: DemoAccount, filters: Record<string, unknown>): boolean {
  const conditions = Array.isArray(filters.conditions) ? filters.conditions : []
  if (!conditions.length) return true
  const checks = conditions.map((raw) => {
    const condition = raw as Record<string, unknown>
    const field = String(condition.field ?? '')
    const op = String(condition.op ?? '>=')
    const value = condition.value
    if (field === 'level' || field === 'rarity' || field === 'price') {
      const actual =
        field === 'price' ? account.price : field === 'level' ? account.summary.level : account.summary.rarity
      const target = Number(value)
      if (!Number.isFinite(target)) return true
      switch (op) {
        case '<':
          return actual < target
        case '<=':
          return actual <= target
        case '=':
          return actual === target
        case '!=':
          return actual !== target
        case '>':
          return actual > target
        default:
          return actual >= target
      }
    }
    const needle = String(value ?? '').toLowerCase()
    if (!needle) return true
    return (
      account.title.toLowerCase().includes(needle) ||
      account.tags.some((tag) => tag.toLowerCase().includes(needle))
    )
  })
  return filters.mode === 'any' ? checks.some(Boolean) : checks.every(Boolean)
}

function bargainResponse(params: URLSearchParams): Record<string, unknown> {
  const minPrice = Number(params.get('min_price') ?? '0') || 0
  const maxPrice = Number(params.get('max_price') ?? '') || Number.POSITIVE_INFINITY
  const source = params.get('source')
  const keyword = params.get('keyword')?.trim().toLowerCase()
  const favoriteOnly = params.get('favorite') === '1'
  const limit = Math.min(100, Math.max(1, Number(params.get('limit') ?? '20') || 20))
  let pool = accounts.filter((account) => account.price >= minPrice && account.price <= maxPrice)
  if (source) pool = pool.filter((account) => account.source === source)
  if (keyword) pool = pool.filter((account) => account.title.toLowerCase().includes(keyword))
  if (favoriteOnly) pool = pool.filter((account) => favorites.has(account.id))
  const ranked = pool
    .map((account) => ({ account, score: Number(valuationFor(account).score) }))
    .sort((left, right) => right.score - left.score)
    .slice(0, limit)
    .map(({ account }, index) => bargainItem(account, favorites.has(account.id), index + 1))
  return {
    game: DEMO_GAME,
    engine: 'demo',
    model_note: 'Demo valuation: base + level + rarity',
    sample_pool: pool.length,
    items: ranked,
    locked_count: 0,
    preview_limit: limit,
  }
}

function marketFor(params: URLSearchParams): Record<string, unknown> {
  const days = Math.min(365, Math.max(7, Number(params.get('days') ?? '30') || 30))
  return marketOverview(days)
}

function trendFor(params: URLSearchParams): Record<string, unknown> {
  const days = Math.min(365, Math.max(7, Number(params.get('days') ?? '30') || 30))
  return priceTrend(days)
}

function mutationResult(): Record<string, unknown> {
  return {
    ok: true,
    action: 'spawn',
    worker_id: 'demo-host-a-w1',
    enabled: true,
    query_window_days: settings.query_window_days,
    daily_proxy_budget: settings.daily_proxy_budget,
    broadcasted: 1,
    sent: 1,
    persisted: true,
    config: liveConfig,
    proxy: proxyPool(),
  }
}

function route(path: string, method: string, params: URLSearchParams, init?: RequestInit): unknown {
  if (path === '/api/auth/status') return { needs_bootstrap: false }
  if (path === '/api/auth/me' || path === '/api/auth/login' || path === '/api/auth/bootstrap') {
    return { user: DEMO_USER }
  }
  if (path === '/api/auth/logout') return { ok: true }
  if (path === '/api/auth/reauth') return { reauth_token: 'demo-reauth', scope: 'demo', expires_in_secs: 300 }
  if (path === '/api/auth/devices') return { items: [] }
  if (path === '/api/auth/devices/approve') return { device_record_id: 1 }
  if (path.startsWith('/api/auth/devices/')) return { ok: true }
  if (path === '/api/auth/totp/setup') return { secret: 'DEMO', otpauth_url: 'otpauth://totp/Glass:demo?secret=DEMO' }
  if (path === '/api/auth/totp/confirm') return { ok: true, recovery_codes: [] }
  if (path === '/api/auth/fingerprint/confirm') return { ok: true }
  if (path === '/api/challenge/init') return { challenge_id: 'demo', server_random: '00'.repeat(32), server_ts: Math.floor(Date.now() / 1000) }
  if (path === '/api/challenge/redeem') return { kid: 'demo', device_key: '11'.repeat(32), device_record_id: 1 }
  if (path === '/api/download-ticket') return { ticket: 'demo', expires_in_secs: 300 }

  if (path === '/api/mappings') return mappings
  if (path === '/api/agents') return { items: [] }
  if (path === '/api/accounts' && method === 'GET') return accountList(params)
  const valuation = path.match(/^\/api\/accounts\/(\d+)\/valuation$/)
  if (valuation) {
    const account = accounts.find((item) => item.id === Number(valuation[1]))
    return account ? valuationFor(account) : json({ detail: 'not found' }, 404)
  }
  const comparables = path.match(/^\/api\/accounts\/(\d+)\/comparables$/)
  if (comparables) {
    const account = accounts.find((item) => item.id === Number(comparables[1]))
    return account ? comparablesFor(account) : json({ detail: 'not found' }, 404)
  }
  const favorite = path.match(/^\/api\/favorites\/(\d+)$/)
  if (favorite) {
    const id = Number(favorite[1])
    if (method === 'DELETE') favorites.delete(id)
    else favorites.add(id)
    persistFavorites()
    return { ok: true, favorite: favorites.has(id) }
  }

  const bargains = path.match(/^\/api\/games\/([^/]+)\/bargains$/)
  if (bargains) return bargainResponse(params)
  const market = path.match(/^\/api\/games\/([^/]+)\/market$/)
  if (market) return marketFor(params)
  const trend = path.match(/^\/api\/games\/([^/]+)\/price-trend$/)
  if (trend) return trendFor(params)

  if (path === '/api/overview') return overview
  if (path === '/api/stats') return overview.stats
  if (path === '/api/stats/trend') return overview.trend
  if (path === '/api/hosts') return hosts
  if (path === '/api/nodes') return nodes
  if (path === '/api/cluster/leader') return overview.leader
  if (path === '/api/cluster/autoscale') return autoscale
  if (path === '/api/cluster/updates') return clusterUpdates
  if (path === '/api/release/latest') return releaseLatest
  if (path === '/api/patrol/status') return patrol
  if (path === '/api/config/live') return method === 'GET' ? liveConfig : mutationResult()
  if (path === '/api/performance') return performance
  if (path === '/api/tasks') return tasks
  const task = path.match(/^\/api\/tasks\/(\d+)$/)
  if (task) return taskDetail
  if (path === '/api/scheduler/metrics') return schedulerMetrics
  if (path === '/api/diagnostics/crawl') return diagnostics()
  if (path === '/api/proxy-pool') return method === 'GET' ? proxyPool() : mutationResult()
  if (path === '/api/proxy-pool/invalidate') return { ok: true, removed: false, proxy: proxyPool() }
  if (path === '/api/adaptive') {
    if (method === 'GET') return adaptiveStatus()
    return { enabled: true }
  }
  const adaptiveSource = path.match(/^\/api\/adaptive\/([^/]+)$/)
  if (adaptiveSource) return { source: decodeURIComponent(adaptiveSource[1]), mode: 'observe', target_block_rate: 0.01, ceiling_interval_ms: 500 }
  if (path === '/api/crawl-sources') return { items: crawlSources }
  if (path === '/api/crawl-targets' || path === '/api/crawl/targets') return { items: crawlTargets }
  const credential = path.match(/^\/api\/crawl-sources\/([^/]+)\/credential$/)
  if (credential) return method === 'GET' ? credentialStatus : mutationResult()
  if (path.startsWith('/api/crawl-sources/')) return mutationResult()

  if (path === '/api/settings') {
    if (method === 'GET') return settings
    const body = bodyJson(init)
    return {
      ...settings,
      query_window_days: Number(body.query_window_days ?? settings.query_window_days),
      daily_proxy_budget: Number(body.daily_proxy_budget ?? settings.daily_proxy_budget),
    }
  }
  if (path === '/api/admin/users') {
    if (method === 'GET') return { items: adminUsers, total: adminUsers.length, page: 1, page_size: 20 }
    return { id: 3, username: 'demo-user', role: 'member' }
  }
  if (path === '/api/admin/invites') {
    if (method === 'GET') return { items: adminInvites, total: adminInvites.length, page: 1, page_size: 20 }
    return adminInvites[0]
  }
  if (path === '/api/admin/audit') return { items: auditEvents, total: auditEvents.length, page: 1, page_size: 50 }
  if (path === '/api/admin/backups') return { items: backups }
  if (path === '/api/admin/backup') return { started: true }
  if (path === '/api/admin/backup/status') return { running: false, stage: 'idle', percent: 0 }
  if (path.startsWith('/api/admin/')) return mutationResult()

  if (path === '/api/runtime/refresh') return { ok: true, sent: 0 }
  if (path === '/api/export/accounts') return { ok: true }
  if (path.startsWith('/api/nodes/')) {
    if (path.endsWith('/exec')) return { exit_code: 0, stdout: 'demo\n', stderr: '' }
    return mutationResult()
  }
  if (path.startsWith('/api/hosts/')) return mutationResult()

  return method === 'GET' ? {} : mutationResult()
}

export function installDemoApi(): void {
  if ((window as unknown as { __glassDemoApi?: boolean }).__glassDemoApi) return
  ;(window as unknown as { __glassDemoApi?: boolean }).__glassDemoApi = true
  const nativeFetch = window.fetch.bind(window)
  window.fetch = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const raw = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
    const url = new URL(raw, window.location.href)
    if (url.pathname === '/healthz') {
      return json({ ok: true, version: '0.1.0', build_id: 'demo', ui_build_id: __UI_BUILD_ID__ })
    }
    if (!url.pathname.startsWith('/api/')) return nativeFetch(input, init)
    const method = (init?.method ?? (input instanceof Request ? input.method : 'GET')).toUpperCase()
    await new Promise((resolve) => window.setTimeout(resolve, 40))
    const body = route(url.pathname, method, url.searchParams, init)
    if (body instanceof Response) return body
    return json(body)
  }
}
