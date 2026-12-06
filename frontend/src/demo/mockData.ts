// Synthetic data for the GitHub Pages demo. Every value is generated here;
// nothing is fetched from a marketplace or copied from a production catalog.

const DAY_MS = 86_400_000
const NOW = Date.now()

const SOURCES = [
  { slug: 'demo-market', name: 'Demo Market', base: 1000 },
  { slug: 'demo-exchange', name: 'Demo Exchange', base: 2000 },
] as const

export const DEMO_GAME = 'Demo Game'
export const DEMO_SOURCES = SOURCES

function fmt(ms: number): string {
  return new Date(ms).toISOString().slice(0, 19).replace('T', ' ')
}

function daysAgo(days: number): string {
  return fmt(NOW - days * DAY_MS)
}

function dayLabel(daysAgoValue: number): string {
  return new Date(NOW - daysAgoValue * DAY_MS).toISOString().slice(0, 10)
}

function round(value: number, digits = 2): number {
  const factor = 10 ** digits
  return Math.round(value * factor) / factor
}

function fairValue(level: number, rarity: number): number {
  return 100 + 25 * level + 10 * rarity
}

export interface DemoAccount {
  id: number
  source: string
  game_id: string
  product_id: string
  title: string
  price: number
  first_price: number
  is_active: boolean
  first_seen_at: string
  created_at: string
  url: null
  favorite: boolean
  predicted_price: number
  price_gap: number
  summary: { level: number; rarity: number }
  computed: []
  tags: string[]
}

export const accounts: DemoAccount[] = Array.from({ length: 80 }, (_, index) => {
  const source = SOURCES[index % SOURCES.length]
  const seq = Math.floor(index / SOURCES.length) + 1
  const level = 5 + ((index * 37) % 76)
  const rarity = 1 + ((index * 11) % 5)
  const price = Math.max(10, Math.round((60 + ((index * 971) % 14_000)) / 10) * 10)
  const fair = fairValue(level, rarity)
  const tags = index % 4 === 0 ? ['featured'] : index % 7 === 0 ? ['bundle'] : []
  return {
    id: index + 1,
    source: source.slug,
    game_id: '1',
    product_id: String(source.base + seq),
    title: `${source.name} listing ${source.base + seq}`,
    price,
    first_price: Math.round((price * 1.12) / 10) * 10,
    is_active: index % 16 !== 15,
    first_seen_at: daysAgo((index * 7) % 30),
    created_at: daysAgo(index % 3),
    url: null,
    favorite: false,
    predicted_price: fair,
    price_gap: round((price - fair) / fair, 4),
    summary: { level, rarity },
    computed: [],
    tags,
  }
})

export function valuationFor(account: DemoAccount): Record<string, unknown> {
  const level = account.summary.level
  const rarity = account.summary.rarity
  const fair = fairValue(level, rarity)
  const p25 = fair * 0.85
  const p75 = fair * 1.15
  const price = account.price
  const ratio = fair / price
  const score = Math.min(100, Math.max(0, 50 + 50 * (ratio - 1)))
  const component = (key: string, label: string, amount: number) => ({
    key,
    label,
    detail: null,
    category: 'attribute',
    amount,
    pct: round((amount / fair) * 100, 1),
  })
  return {
    account_id: account.id,
    game: DEMO_GAME,
    source: account.source,
    source_name: sourceName(account.source),
    title: account.title,
    url: null,
    engine: 'demo',
    price,
    list_p50: round(fair),
    fair_p25: round(p25),
    fair_p50: round(fair),
    fair_p75: round(p75),
    debiased_delta: round(fair - price),
    haggle_discount_pct: null,
    net_profit: round((fair - price) * 0.92),
    safe_profit: round((p25 - price) * 0.92),
    saving: round(fair - price),
    upside_pct: round(((fair - price) / price) * 100, 1),
    roi_pct: round((((fair - price) * 0.92) / price) * 100, 1),
    value_ratio: round(ratio, 4),
    score: round(score, 1),
    is_bargain: ratio >= 1.1,
    risk_flags: [],
    components: [
      component('base', 'Base', 100),
      component('level', 'Level', 25 * level),
      component('rarity', 'Rarity', 10 * rarity),
    ],
  }
}

export function comparablesFor(account: DemoAccount): Record<string, unknown> {
  const peers = accounts
    .filter((peer) => peer.id !== account.id)
    .map((peer) => ({
      peer,
      distance:
        Math.abs(peer.summary.level - account.summary.level) * 1.5 +
        Math.abs(peer.summary.rarity - account.summary.rarity) * 8,
    }))
    .sort((a, b) => a.distance - b.distance)
    .slice(0, 8)
    .map(({ peer, distance }) => {
      const fair = fairValue(peer.summary.level, peer.summary.rarity)
      return {
        account_id: peer.id,
        source: peer.source,
        source_name: sourceName(peer.source),
        title: peer.title,
        url: null,
        price: peer.price,
        fair_p50: round(fair),
        is_active: peer.is_active,
        similarity_pct: round(Math.max(0, 100 - distance), 1),
        price_diff: round(peer.price - fair),
        price_diff_pct: round(((peer.price - fair) / fair) * 100),
        summary: `Lv ${peer.summary.level} · R ${peer.summary.rarity}`,
        risk_flags: [],
      }
    })
  const prices = peers.map((peer) => peer.price).sort((a, b) => a - b)
  const median = prices.length ? prices[Math.floor(prices.length / 2)] : null
  return {
    account_id: account.id,
    game: DEMO_GAME,
    target_price: account.price,
    summary: {
      count: peers.length,
      median_price: median,
      sold_median_price: null,
      vs_median_pct: median ? round(((account.price - median) / median) * 100) : null,
    },
    items: peers,
  }
}

export function bargainItem(account: DemoAccount, favorite: boolean, rank: number): Record<string, unknown> {
  const value = valuationFor(account)
  const price = account.price
  const fair = Number(value.fair_p50)
  const p25 = Number(value.fair_p25)
  const p75 = Number(value.fair_p75)
  const ratio = Number(value.value_ratio)
  const gross = fair - price
  const fee = 0.08
  const net = gross * (1 - fee)
  const liquidity = ratio >= 1.2 ? 'fast' : ratio >= 1.05 ? 'normal' : 'slow'
  return {
    id: account.id,
    account_id: account.id,
    rank,
    source: account.source,
    source_name: sourceName(account.source),
    game_id: 'demo',
    product_id: account.product_id,
    title: account.title,
    price,
    list_p50: round(fair),
    fair_p25: round(p25),
    fair_p50: round(fair),
    fair_p75: round(p75),
    fair_price: round(fair),
    fee_rate: fee,
    gross_profit: round(gross),
    net_profit: round(net),
    safe_profit: round((p25 - price) * (1 - fee)),
    upside_pct: round((gross / price) * 100, 1),
    roi_pct: round((net / price) * 100, 1),
    profit_score: Number(value.score),
    saving: round(gross),
    spread: round(gross),
    discount_pct: round((1 - price / fair) * 100, 1),
    value_ratio: round(ratio, 4),
    score: Number(value.score),
    is_bargain: ratio >= 1.1,
    highlights:
      ratio >= 1.1
        ? ['Below fair value']
        : account.summary.level >= 50
          ? ['High level']
          : [],
    favorite,
    first_seen_at: account.first_seen_at,
    sell_prob_72h: round(Math.min(0.95, Math.max(0.1, (ratio - 1) * 0.5 + 0.5)), 4),
    expected_days: ratio >= 1.2 ? 3 : ratio >= 1.05 ? 7 : 21,
    liquidity_tier: liquidity,
    trap_risk: 0.05,
    risk_flags: [],
  }
}

export function marketOverview(days: number): Record<string, unknown> {
  const daily = Array.from({ length: days }, (_, index) => {
    const label = dayLabel(days - 1 - index)
    const base = 1200 + 380 * Math.sin(index / 4) + index * 12
    return {
      day: label,
      new_count: 2 + (index % 4),
      delisted: index % 5 === 0 ? 1 : 0,
      inventory: 45 + index,
      p25: round(base * 0.8),
      median: round(base),
      p75: round(base * 1.25),
    }
  })
  const bands = daily.map((point, index) => ({
    day: point.day,
    counts: [
      8 + (index % 5),
      12 + (index % 7),
      18 + (index % 4),
      10 + (index % 6),
      4 + (index % 3),
    ],
  }))
  return {
    days,
    daily,
    bands,
    dom: [
      { label: '0–3天', count: 12 },
      { label: '3–7天', count: 24 },
      { label: '7–14天', count: 18 },
      { label: '14–30天', count: 9 },
      { label: '30天+', count: 4 },
    ],
    dom_median: 7.4,
    hours: Array.from({ length: 24 }, (_, hour) => ({
      label: String(hour).padStart(2, '0'),
      count: 1 + ((hour * 7 + 3) % 9),
    })),
    agents: [],
    valuation: [
      { label: '<0.8×', count: 6 },
      { label: '0.8–1.0×', count: 19 },
      { label: '1.0–1.2×', count: 26 },
      { label: '1.2–1.5×', count: 12 },
      { label: '>1.5×', count: 5 },
    ],
  }
}

export function priceTrend(days: number): Record<string, unknown> {
  return {
    items: Array.from({ length: days }, (_, index) => {
      const base = 1100 + 320 * Math.sin(index / 5) + index * 10
      return {
        day: dayLabel(days - 1 - index),
        p25: round(base * 0.82),
        median: round(base),
        p75: round(base * 1.2),
        min: round(base * 0.6),
        max: round(base * 1.6),
        premium: null,
        n: 3 + (index % 5),
        baseline: null,
      }
    }),
  }
}

export function sourceName(slug: string): string {
  return SOURCES.find((source) => source.slug === slug)?.name ?? slug
}

export const mappings = {
  sources: Object.fromEntries(SOURCES.map((source) => [source.slug, source.name])),
  games: {
    [DEMO_GAME]: Object.fromEntries(SOURCES.map((source) => [source.slug, '1'])),
  },
  schemas: {
    [DEMO_GAME]: {
      filters: [
        { key: 'level', label: 'Level', kind: 'num' },
        { key: 'rarity', label: 'Rarity', kind: 'num' },
        { key: 'tag', label: 'Tag', kind: 'tag' },
      ],
      dimensions: [
        { key: 'level', label: 'Level', kind: 'num' },
        { key: 'rarity', label: 'Rarity', kind: 'num' },
      ],
      agent: {
        enabled: false,
        progression: false,
        constellation: '',
        refinement: '',
        c_max: 0,
        r_max: 0,
      },
    },
  },
  hot_picks: {},
  computed: {},
}

const LAST_SEEN = fmt(NOW - 15_000)

export const nodes = [
  {
    worker_id: 'demo-host-a-w0',
    name: 'demo-host-a-w0',
    platform: 'linux',
    version: '0.1.0',
    status: 'online',
    host_id: 'demo-host-a',
    capacity: 4,
    max_capacity: 6,
    active_tasks: 1,
    cpu: 18,
    mem_used_mb: 512,
    mem_total_mb: 4096,
    last_heartbeat: LAST_SEEN,
    node_type: 'worker',
  },
  {
    worker_id: 'demo-host-a-w1',
    name: 'demo-host-a-w1',
    platform: 'linux',
    version: '0.1.0',
    status: 'online',
    host_id: 'demo-host-a',
    capacity: 3,
    max_capacity: 6,
    active_tasks: 1,
    cpu: 22,
    mem_used_mb: 640,
    mem_total_mb: 4096,
    last_heartbeat: LAST_SEEN,
    node_type: 'worker',
  },
  {
    worker_id: 'demo-host-b-w0',
    name: 'demo-host-b-w0',
    platform: 'darwin',
    version: '0.1.0',
    status: 'online',
    host_id: 'demo-host-b',
    capacity: 2,
    max_capacity: 4,
    active_tasks: 0,
    cpu: 12,
    mem_used_mb: 384,
    mem_total_mb: 8192,
    last_heartbeat: LAST_SEEN,
    node_type: 'worker',
  },
]

export const hosts = [
  {
    host_id: 'demo-host-a',
    name: 'Demo Host A',
    platform: 'linux',
    version: '0.1.0',
    machine_id: 'demo-host-a',
    min_workers: 1,
    max_workers: 3,
    active_workers: 2,
    cpu: 21,
    mem_used_mb: 1152,
    mem_total_mb: 4096,
    status: 'online',
    last_heartbeat: LAST_SEEN,
    workers: nodes.slice(0, 2),
  },
  {
    host_id: 'demo-host-b',
    name: 'Demo Host B',
    platform: 'darwin',
    version: '0.1.0',
    machine_id: 'demo-host-b',
    min_workers: 0,
    max_workers: 2,
    active_workers: 1,
    cpu: 12,
    mem_used_mb: 384,
    mem_total_mb: 8192,
    status: 'online',
    last_heartbeat: LAST_SEEN,
    workers: nodes.slice(2),
  },
]

export const crawlSources = SOURCES.map((source) => ({
  source: source.slug,
  name: source.name,
  enabled: true,
  platform: 'demo',
  credential_id: null,
  credential_configured: true,
  require_proxy: false,
  lease_per_worker: false,
  rate_ms: 500,
  rate_ms_default: 500,
  requires_browser: false,
  games: 1,
  updated_at: LAST_SEEN,
  health: 'healthy',
  health_reason: null,
  health_since: daysAgo(12),
  health_failures: 0,
  cooldown_until: null,
  cooldown_active: false,
  consecutive_blocks: 0,
}))

export const crawlTargets = SOURCES.map((source) => ({
  source: source.slug,
  game_id: '1',
  platform: 'demo',
  enabled: true,
  source_enabled: true,
  active_count: 40,
  mode: 'forward',
  backfill_status: 'idle',
  backfill_phase: null,
  backfill_page: 1,
  backfill_remaining: 0,
  backfill_pages_done: 12,
  backfill_new_accounts: 40,
  backfill_skipped: 0,
  backfill_error: null,
  backfill_reason: null,
  backfill_waiting: false,
  backfill_can_skip: false,
  backfill_supported: true,
}))

export const detailProgress = SOURCES.map((source) => ({
  source: source.slug,
  game_id: 'demo',
  active_total: 40,
  detail_done: 40,
  detail_missing: 0,
  remaining_tasks: 0,
}))

const taskItems = Array.from({ length: 8 }, (_, index) => {
  const source = SOURCES[index % SOURCES.length]
  const type = ['list', 'detail', 'check_active', 'detail', 'list', 'detail', 'check_active', 'list'][index]
  return {
    id: 1200 - index,
    task_type: type,
    source: source.slug,
    status: index < 2 ? 'leased' : index < 5 ? 'done' : 'pending',
    payload: { source: source.slug, game_id: '1', page: 1 + index },
    attempts: index < 5 ? 1 : 0,
    duration_ms: index < 5 ? 320 + index * 40 : null,
    error: null,
    updated_at: daysAgo(0),
    created_at: daysAgo(0),
    lease_owner: index < 2 ? 'demo-host-a-w0' : null,
  }
})

export const tasks = {
  summary: { pending: 3, leased: 2, done: 120, dead: 0, total: 125 },
  lanes: [
    { source: 'demo-market', lane: 'list', depth: 1, deferred: 0, oldest: LAST_SEEN, oldest_minutes: 1, max_priority: 5 },
    { source: 'demo-exchange', lane: 'detail', depth: 2, deferred: 0, oldest: LAST_SEEN, oldest_minutes: 2, max_priority: 5 },
  ],
  shards: {},
  items: taskItems,
}

export const taskDetail = {
  ...taskItems[0],
  payload_json: JSON.stringify(taskItems[0].payload),
  result_json: '{"items":1}',
  require_proxy: false,
}

function laneMetric(lane: string, done: number) {
  return {
    lane,
    done,
    dead: 0,
    leased: lane === 'list' ? 1 : 1,
    pending: lane === 'list' ? 1 : 2,
    deferred: 0,
    oldest_minutes: 1,
    avg_duration_ms: 340,
    total_duration_ms: done * 340,
  }
}

function sourceMetric(source: string) {
  return {
    source,
    done: 60,
    dead: 0,
    leased: 1,
    pending: 1,
    deferred: 0,
    oldest_minutes: 1,
    avg_duration_ms: 330,
    lanes: {
      list: { done: 20, dead: 0, leased: 1, pending: 1, deferred: 0, oldest_minutes: 1 },
      detail: { done: 30, dead: 0, leased: 0, pending: 0, deferred: 0, oldest_minutes: 0 },
      check_active: { done: 10, dead: 0, leased: 0, pending: 0, deferred: 0, oldest_minutes: 0 },
    },
  }
}

export const schedulerMetrics = {
  window_minutes: 60,
  bucket_minutes: 5,
  generated_at: LAST_SEEN,
  totals: {
    done: 120,
    dead: 0,
    leased: 2,
    pending: 3,
    deferred: 0,
    oldest_minutes: 1,
    avg_duration_ms: 335,
    throughput_per_min: 2,
    error_rate: 0,
  },
  by_lane: [laneMetric('list', 40), laneMetric('detail', 60), laneMetric('check_active', 20)],
  by_source: [sourceMetric('demo-market'), sourceMetric('demo-exchange')],
  timeline: Array.from({ length: 12 }, (_, index) => ({
    label: `${19 + Math.floor(index / 6)}:${String((index % 6) * 10).padStart(2, '0')}`,
    ts: fmt(NOW - (11 - index) * 5 * 60_000),
    done: 6 + (index % 4),
    dead: 0,
    by_lane: { list: 2, detail: 4, check_active: 1 },
  })),
  new_accounts: Array.from({ length: 12 }, (_, index) => ({
    label: `${19 + Math.floor(index / 6)}:${String((index % 6) * 10).padStart(2, '0')}`,
    ts: fmt(NOW - (11 - index) * 5 * 60_000),
    count: 1 + (index % 4),
    by_source: { 'demo-market': 1, 'demo-exchange': index % 2 },
  })),
}

export const overview = {
  stats: {
    total: accounts.length,
    sold: 5,
    by_source: SOURCES.map((source) => ({
      source: source.slug,
      count: accounts.filter((account) => account.source === source.slug).length,
    })),
    by_game: SOURCES.map((source) => ({ source: source.slug, game_id: '1', count: 40 })),
  },
  trend: Array.from({ length: 30 }, (_, index) => ({
    day: dayLabel(29 - index),
    count: 1 + (index % 4),
  })),
  nodes,
  tasks,
  crawl_targets: crawlTargets,
  crawl_sources: crawlSources,
  detail_progress: detailProgress,
  leader: {
    host: 'demo-master',
    machine_id: 'demo-master',
    instance_id: 'demo-master',
    leader: 'demo-master',
    is_leader: true,
    mode: 'demo',
  },
  storage: {
    mode: 'sqlite (demo)',
    leader: 'demo-master',
    nodes: [{ id: 'demo-master', addr: 'browser', suffrage: 'leader', reachable: true }],
  },
  proxy: proxyPool(),
}

export const liveConfig = {
  autoscale: {
    enabled: true,
    scale_up_ratio: 0.8,
    scale_up_cooldown: 60,
    idle_down_seconds: 300,
    min_host_avail_mb: 512,
    min_workers: 1,
    max_workers: 4,
  },
  elastic: {
    browser_idle_sleep_seconds: 120,
    low_battery_sleep_pct: 20,
    capacity_min: 1,
    capacity_max: 4,
    mem_per_slot_mb: 256,
    mem_reserve_mb: 512,
    cpu_high_pct: 85,
  },
  crawl: {
    max_pages: 50,
    detail_interval_seconds: 600,
    rate_limit_enabled: true,
    rate_limit_rps: 2,
    rate_limit_burst: 4,
    rate_limit_jitter: 0.2,
    block_cooldown_base: 30,
    block_cooldown_max: 300,
    fallback_worker: true,
    fallback_always: false,
    fallback_capacity: 1,
  },
  burst: {
    enabled: false,
    provider: 'webhook',
    max_instances: 0,
    cooldown_seconds: 60,
    worker_capacity: 1,
    spawn_url: '',
    destroy_url: '',
    fly_app: '',
    fly_image: '',
    fly_region: '',
    fly_memory_mb: 512,
    fly_cpus: 1,
    api_token_configured: false,
  },
}

export const autoscale = {
  enabled: true,
  scale_up_ratio: 0.8,
  scale_up_cooldown: 60,
  idle_down_seconds: 300,
  min_host_avail_mb: 512,
  hosts_total: 2,
  hosts_online: 2,
  pinned_workers: 2,
  ephemeral_workers: 1,
  burst: {
    enabled: false,
    provider: 'webhook',
    max_instances: 0,
    active_instances: 0,
    instances: [],
  },
}

const patrolReport = {
  status: 'healthy',
  checked_at: LAST_SEEN,
  summary: {
    workers_total: 3,
    workers_online: 3,
    hosts_total: 2,
    hosts_online: 2,
    pending: 3,
    leased: 2,
    dead: 0,
    burst_active: 0,
  },
  issues: [],
  actions: [],
  notified: false,
}

export const patrol = {
  enabled: true,
  interval_seconds: 300,
  last_report: patrolReport,
  history: [
    {
      id: 1,
      status: 'healthy',
      issues_count: 0,
      actions_count: 0,
      notified: 0,
      created_at: LAST_SEEN,
      report: patrolReport,
    },
  ],
}

export const performance = {
  enabled: true,
  uptime_seconds: 3600,
  slow_threshold_ms: 200,
  span_count: 3,
  process: { threads: 18, rss_mb: 96, rss_peak_mb: 128, cpu_percent: 4.2 },
  memory_history: [],
  spans: [
    {
      name: '/api/overview',
      count: 60,
      errors: 0,
      total_ms: 5400,
      avg_ms: 90,
      p50_ms: 80,
      p95_ms: 150,
      p99_ms: 180,
      max_ms: 210,
      last_ms: 88,
      last_at: NOW,
    },
  ],
  recent_slow: [],
}

export function proxyPool(): Record<string, unknown> {
  return {
    enabled: false,
    pools: [],
    pool_count: 0,
    paused: false,
    pause_seconds_remaining: 0,
    configured: false,
    fallback: 'direct',
    leases: [],
    active_leases: 0,
    workers: 3,
    surplus: null,
    surplus_updated_at: null,
    fetches: 0,
    cache_hits: 0,
    hit_rate: 0,
    fetches_1h: 0,
    fetches_24h: 0,
    fetches_by_source_1h: {},
    fetches_by_source_24h: {},
    fetches_by_task_type_1h: {},
    fetches_by_task_type_24h: {},
    broker_leases: [],
    daily_rate: 0,
    extractions_1h: 0,
    extractions_24h: 0,
  }
}

export function adaptiveStatus(): Record<string, unknown> {
  return {
    enabled: true,
    sources: SOURCES.map((source) => ({
      source: source.slug,
      mode: 'observe',
      base_interval_ms: 500,
      target_block_rate: 0.01,
      ceiling_interval_ms: 520,
      attempts: 40,
      requests: 44,
      valid_pages: 40,
      business_valid_pages: 38,
      blocked: 0,
      blocked_egress: 0,
      leases: 10,
      block_rate: 0,
      pages_per_lease: 4,
      arms: [],
      suggested_interval_ms: 500,
      updated_at: LAST_SEEN,
    })),
  }
}

export function diagnostics(): Record<string, unknown> {
  const budget = {
    limit: 2000,
    used: 0,
    reserved: 0,
    remaining_today: 2000,
    allowed_now: 2000,
    refill_per_hour: 2000,
    burst: 20,
    paced_out: false,
    exhausted: false,
    resets_at: LAST_SEEN,
  }
  return {
    generated_at: LAST_SEEN,
    window: '1h',
    window_minutes: 60,
    budget: { ...budget, last_hour_extractions: 0, projected_exhaustion_at: null },
    queues: {
      pending_total: 3,
      leased_total: 2,
      deferred_pending: 0,
      by_lane: [
        { lane: 'list', pending: 1, leased: 1 },
        { lane: 'detail', pending: 2, leased: 1 },
      ],
    },
    usage: {
      extractions: 0,
      reuses: 0,
      failures: 0,
      by_source: [],
      by_lane: [],
      by_task_type: [],
    },
    sources: SOURCES.map((source) => ({
      source: source.slug,
      enabled: true,
      require_proxy: false,
      rate_ms: 500,
      health: 'healthy',
      consecutive_failures: 0,
      cooldown_until: null,
    })),
    adaptive: (adaptiveStatus().sources as Array<Record<string, unknown>>).map((source) => ({
      ...source,
      arms: [],
    })),
    leases: { active: 0, short_ttl: 0, rows: [] },
    flags: [],
  }
}

export const adminUsers = [
  {
    id: 1,
    username: 'demo',
    display_name: 'Demo Admin',
    role: 'admin',
    is_active: true,
    inviter_name: null,
    invite_code: null,
    active_sessions: 1,
    last_login_at: LAST_SEEN,
  },
  {
    id: 2,
    username: 'demo-member',
    display_name: 'Demo Member',
    role: 'member',
    is_active: true,
    inviter_name: 'demo',
    invite_code: 'DEMO-2026',
    active_sessions: 0,
    last_login_at: daysAgo(2),
  },
]

export const adminInvites = [
  {
    code: 'DEMO-2026',
    role: 'member',
    role_label: '成员',
    used_count: 1,
    max_uses: 5,
    expires_at: null,
    note: 'GitHub Pages demo invite',
    redeemed_by: ['demo-member'],
    creator_name: 'demo',
    status: 'active',
  },
]

export const auditEvents = Array.from({ length: 5 }, (_, index) => ({
  id: 100 - index,
  ts: daysAgo(index),
  actor_id: 1,
  actor: 'demo',
  role: 'admin',
  action: ['login', 'update_settings', 'export_accounts', 'login', 'scale_host'][index],
  target: '-',
  ip: '127.0.0.1',
  result: 'ok',
  meta: null,
}))

export const backups = [
  {
    name: 'catalog-20261206.db.zst',
    size: 2_400_000,
    created_at: daysAgo(1),
  },
]

export const settings = {
  query_window_days: 30,
  daily_proxy_budget: 2000,
  hot_picks: {},
}

export const releaseLatest = {
  version: '0.1.0',
  file: 'glass-host',
  sha256: 'demo',
  signature: 'demo',
  created_at: LAST_SEEN,
}

export const clusterUpdates = {
  version: '0.1.0',
  status: 'idle',
  canary_worker: null,
  sent: [],
}

export const credentialStatus = {
  credential_configured: true,
  cookie_configured: false,
  refresh_token_configured: false,
  version: 1,
  updated_at: LAST_SEEN,
}
