// Wire types generated from the Rust structs (ts-rs). Regenerate with:
//   cargo test -p glass-proto -p glass-master -p glass-core -- export_bindings
import type { AccountRow } from './generated/AccountRow'
import type { BargainItem as GeneratedBargainItem } from './generated/BargainItem'

export type { AccountRow, GeneratedBargainItem }
export type { MasterEvent } from './generated/MasterEvent'

export type UserRole = 'admin' | 'tenant' | 'vip' | 'member'

export type TabKey =
  | 'overview'
  | 'bargains'
  | 'accounts'
  | 'favorites'
  | 'game'
  | 'admin'
  | 'settings'

export interface User {
  id: number
  username: string
  display_name?: string
  role: UserRole
  is_active?: boolean
  totp_enabled?: boolean
}

export interface TotpSetupResponse {
  secret: string
  otpauth_url: string
}

export interface ReauthResponse {
  reauth_token: string
  scope: string
  expires_in_secs: number
}

export interface UserDevice {
  id: number
  label: string
  user_agent: string
  created_at: string
  last_seen_at: string
  revoked_at: string | null
}

export interface AuthStatus {
  needs_bootstrap: boolean
}

export interface AuthResponse {
  user: User
}

export interface SchemaFilter {
  key?: string
  label: string
  kind?: 'num' | 'text' | 'toggle'
  tag?: string
}

export interface AgentCapability {
  enabled: boolean
  progression: boolean
  constellation: string
  refinement: string
  c_max: number
  r_max: number
}

export interface GameSchema {
  filters?: SchemaFilter[]
  dimensions?: Array<{ key: string; label: string; kind?: 'num' | 'text' }>
  agent?: AgentCapability
}

export interface HotPick {
  name: string
  c: number
  r: number
}

export interface MappingsResponse {
  sources: Record<string, string>
  games: Record<string, Record<string, string>>
  schemas?: Record<string, GameSchema>
  hot_picks?: Record<string, HotPick[]>
  computed?: Record<string, Array<{ id: string; label: string; expr: string }>>
}

export interface AgentOption {
  name: string
  count: number
}

export interface MarketDayPoint {
  day: string
  new_count: number
  delisted: number
  inventory: number
  p25: number | null
  median: number | null
  p75: number | null
}

export interface MarketBandDay {
  day: string
  counts: [number, number, number, number, number]
}

export interface MarketHistBucket {
  label: string
  count: number
}

export interface MarketAgentLevel {
  c: number
  count: number
  median: number
}

export interface MarketAgentLadder {
  name: string
  total: number
  median: number
  levels: MarketAgentLevel[]
}

export interface MarketOverview {
  days: number
  daily: MarketDayPoint[]
  bands: MarketBandDay[]
  dom: MarketHistBucket[]
  dom_median: number
  hours: MarketHistBucket[]
  agents: MarketAgentLadder[]
  valuation: MarketHistBucket[]
}

export interface ComputedValue {
  label: string
  value: number
}

export interface AccountItem extends AccountRow {
  url?: string | null
  predicted_price?: number | null
  price_gap?: number | null
  favorite?: boolean
  summary?: {
    level?: number
    rarity?: number
  }
  computed?: ComputedValue[]
  tags?: string[]
}

export interface AccountsResponse {
  items: AccountItem[]
  total: number
  page: number
  size: number
}

export interface BargainItem extends GeneratedBargainItem {
  url?: string | null
}

export interface BargainsResponse {
  game: string
  engine: string
  model_note?: string
  sample_pool: number
  items: BargainItem[]
  locked_count?: number
  preview_limit?: number
}

export interface ValuationComponent {
  key: string
  label: string
  detail?: string
  category?: string
  amount: number
  pct: number
}

export interface ValuationData {
  account_id: number
  game?: string
  source?: string
  source_name?: string
  title?: string
  url?: string | null
  engine?: string
  price?: number | null
  list_p50?: number | null
  fair_p25?: number | null
  fair_p50?: number | null
  fair_p75?: number | null
  debiased_delta?: number | null
  haggle_discount_pct?: number | null
  net_profit?: number | null
  safe_profit?: number | null
  saving?: number | null
  upside_pct?: number | null
  roi_pct?: number | null
  value_ratio?: number | null
  score?: number | null
  is_bargain?: boolean
  risk_flags?: string[]
  components?: ValuationComponent[]
}

export interface ComparableAccount {
  account_id: number
  source: string
  source_name?: string
  title: string
  url?: string | null
  price: number
  fair_p50?: number | null
  is_active: boolean
  sold_status?: string
  similarity_pct: number
  price_diff?: number | null
  price_diff_pct?: number | null
  summary?: string
  risk_flags?: string[]
}

export interface ComparableSummary {
  count: number
  median_price?: number | null
  sold_median_price?: number | null
  vs_median_pct?: number | null
}

export interface AccountComparablesResponse {
  account_id: number
  game?: string
  target_price?: number | null
  summary: ComparableSummary
  items: ComparableAccount[]
}

export interface PriceTrendPoint {
  day: string
  p25: number
  median: number | null
  p75: number
  min: number
  max: number
  premium?: number | null
  n: number
  baseline?: number | null
}

export type WorkerStatus = 'online' | 'sleeping' | 'draining' | 'updating' | 'offline'

export interface WorkerNode {
  worker_id: string
  name?: string
  platform?: string
  version?: string
  status: WorkerStatus
  update_phase?: string
  target_version?: string
  node_type?: string
  host_id?: string
  ephemeral?: boolean | number
  rqlite_node_id?: string
  rqlite_suffrage?: string
  capabilities?: string
  capacity?: number
  max_capacity?: number
  active_tasks?: number
  cpu?: number | null
  mem_used_mb?: number | null
  mem_total_mb?: number | null
  mem_avail_mb?: number | null
  proc_cpu?: number | null
  proc_mem_mb?: number | null
  browser_awake?: boolean | number | null
  disk_percent?: number | null
  disk_used_gb?: number | null
  disk_total_gb?: number | null
  battery_level?: number | null
  battery_charging?: boolean | null
  battery_hours?: number | null
  battery_temp?: number | null
  last_heartbeat?: string
  browser?: boolean
  ipv6_pool?: boolean
}

export interface HostNode {
  host_id: string
  name?: string
  platform?: string
  version?: string
  machine_id?: string
  min_workers: number
  max_workers: number
  active_workers: number
  cpu?: number | null
  mem_used_mb?: number | null
  mem_total_mb?: number | null
  mem_avail_mb?: number | null
  disk_percent?: number | null
  battery_level?: number | null
  battery_charging?: boolean | null
  status: 'online' | 'offline'
  last_heartbeat?: string
  workers?: WorkerNode[]
}

export interface DetailProgressItem {
  source: string
  game_id: string
  active_total: number
  detail_done: number
  detail_missing: number
  remaining_tasks: number
}

export interface TaskErrorAttempt {
  attempt?: number
  at?: string
  worker_id?: string
  outcome?: string
  error_kind?: string
  phase?: string
  proxy_used?: boolean
  egress?: string
  lease_id?: string
  failed_item_id?: string
  signal?: string
  duration_ms?: number
  proxy_wait_ms?: number
  rate_wait_ms?: number
  warm_ms?: number
  fetch_ms?: number
  message?: string
}

export interface TaskErrorContext {
  attempts?: TaskErrorAttempt[]
}

export interface TaskItem {
  id: number
  task_type: string
  source?: string
  status: string
  payload?: string | Record<string, unknown>
  attempts?: number
  duration_ms?: number | null
  error?: string | null
  last_error?: string | null
  error_context?: TaskErrorContext | null
  updated_at?: string
  created_at?: string
  lease_owner?: string | null
  credential_id?: string | null
}

export interface TaskDetail extends TaskItem {
  payload_json?: string
  result_json?: string
  require_proxy?: boolean
}

export interface LaneStatItem {
  source: string
  lane: string
  depth: number
  deferred: number
  oldest: string
  oldest_minutes: number
  max_priority: number
}

export interface TasksResponse {
  summary: {
    pending?: number
    leased?: number
    done?: number
    dead?: number
    total?: number
  }
  lanes?: LaneStatItem[]
  shards?: Record<string, string[]>
  items: TaskItem[]
}

export type SchedulerWindow = '1h' | '6h' | '24h' | '7d' | '30d'

export interface SchedulerLaneMetric {
  lane: string
  done: number
  dead: number
  leased: number
  pending: number
  deferred: number
  oldest_minutes: number
  avg_duration_ms: number
  total_duration_ms: number
}

export interface SchedulerSourceLaneMetric {
  done: number
  dead: number
  leased: number
  pending: number
  deferred: number
  oldest_minutes: number
}

export interface SchedulerSourceMetric {
  source: string
  done: number
  dead: number
  leased: number
  pending: number
  deferred: number
  oldest_minutes: number
  avg_duration_ms: number
  lanes: Record<string, SchedulerSourceLaneMetric>
}

export interface SchedulerTimelineBucket {
  label: string
  ts: string
  done: number
  dead: number
  by_lane: Record<string, number>
}

export interface SchedulerNewAccountsBucket {
  label: string
  ts: string
  count: number
  by_source: Record<string, number>
}

export interface SchedulerMetricsResponse {
  window_minutes: number
  bucket_minutes: number
  generated_at: string
  totals: {
    done: number
    dead: number
    leased: number
    pending: number
    deferred: number
    oldest_minutes: number
    avg_duration_ms: number
    throughput_per_min: number
    error_rate: number
  }
  by_lane: SchedulerLaneMetric[]
  by_source: SchedulerSourceMetric[]
  timeline: SchedulerTimelineBucket[]
  new_accounts?: SchedulerNewAccountsBucket[]
}

export interface CrawlTarget {
  source: string
  game_id: string
  platform?: string
  enabled: boolean
  source_enabled?: boolean
  active_count?: number
  mode?: 'forward' | 'backward'
  backfill_status?: 'idle' | 'running' | 'paused' | 'stopped' | 'completed' | 'failed'
  backfill_phase?: 'list' | 'details' | null
  backfill_page?: number | null
  backfill_remaining?: number
  backfill_pages_done?: number
  backfill_new_accounts?: number
  backfill_skipped?: number
  backfill_error?: string | null
  backfill_reason?: string | null
  backfill_waiting?: boolean | null
  backfill_can_skip?: boolean
  backfill_supported?: boolean
}

export interface CrawlSource {
  source: string
  name: string
  enabled: boolean
  platform: string
  credential_id: string | null
  credential_configured: boolean
  require_proxy: boolean
  /** Per-worker exclusive proxy lease (one IP never shared across workers). */
  lease_per_worker?: boolean
  /** Operator-set per-request interval in ms (`0` = host default). */
  rate_ms?: number
  /** Host built-in interval used when `rate_ms` is `0`. */
  rate_ms_default?: number
  requires_browser: boolean
  games: number
  updated_at?: string | null
  /** Observed crawlability; absent/unknown until the master records a result. */
  health?: 'unknown' | 'healthy' | 'degraded' | 'broken'
  /** Latest structural failure reason (`waf`, `fatal`, `auth_expired`). */
  health_reason?: string | null
  /** When the current health state began. */
  health_since?: string | null
  /** Consecutive structural failures since the last success. */
  health_failures?: number
  cooldown_until?: string | null
  cooldown_active?: boolean
  consecutive_blocks?: number
}

export interface CrawlSourceListResponse {
  items: CrawlSource[]
}

export interface CredentialStatus {
  credential_configured: boolean
  cookie_configured: boolean
  refresh_token_configured: boolean
  version: number
  updated_at?: string | null
}

export interface ProxyLeaseItem {
  identity?: string
  worker_id?: string
  source?: string
  egress?: string
  remaining?: number
  expires_at?: number
  exclusive?: boolean
  hits?: number
  ttl?: number
}

export interface ProxyInvalidationItem {
  egress: string
  reason: string
  at?: number
}

export interface ProxyPoolEndpoint {
  id: string
  name: string
  url: string
  enabled: boolean
}

export interface ProxyPoolStatus {
  enabled?: boolean
  pools?: ProxyPoolEndpoint[]
  pool_count?: number
  paused?: boolean
  pause_seconds_remaining?: number
  configured?: boolean
  fallback?: 'direct' | 'static' | 'raise'
  cooldown_until?: number
  last_error?: string
  leases?: ProxyLeaseItem[]
  active_leases?: number
  workers?: number
  surplus?: number | null
  surplus_updated_at?: string | null
  fetches?: number
  cache_hits?: number
  hit_rate?: number
  fetches_1h?: number
  fetches_24h?: number
  fetches_by_source_1h?: Record<string, number>
  fetches_by_source_24h?: Record<string, number>
  fetches_by_task_type_1h?: Record<string, number>
  fetches_by_task_type_24h?: Record<string, number>
  broker_leases?: Array<{
    lease_id: string
    egress: string
    ttl_secs: number
    supported_sources: string[]
    quarantined_sources: string[]
    hosts: string[]
  }>
  daily_rate?: number
  extractions_1h?: number
  extractions_24h?: number
  budget?: BudgetStatus
  est_days?: number | null
  failures?: number
  recent_invalidations?: ProxyInvalidationItem[]
}

export interface BudgetStatus {
  limit: number
  used: number
  reserved: number
  remaining_today: number
  allowed_now: number
  refill_per_hour: number
  burst: number
  paced_out: boolean
  exhausted: boolean
  resets_at: string
}

export type AdaptiveMode = 'off' | 'observe' | 'auto'

export interface AdaptiveArmReport {
  arm: string
  attempts: number
  requests: number
  valid_pages: number
  extractions: number
  blocked: number
  leases: number
  block_rate: number
  pages_per_lease: number
  cost_per_1k_valid_pages: number
}

export interface AdaptiveReport {
  source: string
  mode: AdaptiveMode
  base_interval_ms: number
  target_block_rate: number
  ceiling_interval_ms: number | null
  attempts: number
  requests: number
  valid_pages: number
  business_valid_pages: number
  blocked: number
  blocked_egress: number
  leases: number
  block_rate: number
  pages_per_lease: number
  arms: AdaptiveArmReport[]
}

export interface AdaptiveSnapshot extends AdaptiveReport {
  suggested_interval_ms: number | null
  updated_at: string
}

export interface AdaptiveStatus {
  enabled: boolean
  sources: AdaptiveSnapshot[]
}

export interface DiagFlag {
  code: string
  severity: 'error' | 'warn' | 'info'
  scope: string
  message: string
  evidence: Record<string, unknown>
}

export interface UsageBucket {
  key: string
  extractions: number
  reuses: number
  failures: number
}

export interface CrawlDiagnostics {
  generated_at: string
  window: string
  window_minutes: number
  budget: BudgetStatus & {
    last_hour_extractions: number
    projected_exhaustion_at: string | null
  }
  queues: {
    pending_total: number
    leased_total: number
    deferred_pending: number
    by_lane: Array<{ lane: string; pending: number; leased: number }>
  }
  usage: {
    extractions: number
    reuses: number
    failures: number
    by_source: UsageBucket[]
    by_lane: UsageBucket[]
    by_task_type: UsageBucket[]
  }
  sources: Array<{
    source: string
    enabled: boolean
    require_proxy: boolean
    rate_ms: number
    health: string
    consecutive_failures: number
    cooldown_until: string | null
  }>
  adaptive: AdaptiveReport[]
  leases: {
    active: number
    short_ttl: number
    rows: Array<{
      source: string
      egress: string
      worker_id: string
      ttl_secs: number
      remaining_secs: number
    }>
  }
  flags: DiagFlag[]
}

export interface OverviewResponse {
  stats: {
    total: number
    sold?: number
    by_source: Array<{ source: string; count: number }>
    by_game: Array<{ source: string; game_id: string; count: number }>
  }
  trend: Array<{ day: string; count: number }>
  trend_by_source?: Record<string, Record<string, number>>
  nodes: WorkerNode[]
  tasks: TasksResponse
  crawl_targets: CrawlTarget[]
  crawl_sources?: CrawlSource[]
  detail_progress?: DetailProgressItem[]
  leader: {
    host?: string
    machine_id?: string
    instance_id?: string
    leader?: string
    is_leader?: boolean
    mode?: string
  }
  storage: {
    mode?: string
    leader?: string | null
    nodes?: Array<{ id: string; addr?: string; suffrage?: string; reachable?: boolean }>
    error?: string
  }
  proxy?: ProxyPoolStatus & {
    workers?: number
  }
}

export interface ReleaseManifest {
  version: string
  file: string
  sha256: string
  signature: string
  created_at?: string
  artifacts?: Record<string, { file: string; sha256: string; has_native?: boolean }>
}

export interface UpdateState {
  version?: string
  status?: string
  canary_worker?: string | null
  sent?: string[]
  error?: string
  reason?: string
}

export interface BackupItem {
  name: string
  size: number
  created_at: string
}

export interface BackupProgress {
  running: boolean
  stage: string
  percent: number
  name?: string | null
  size?: number | null
  accounts?: number | null
  details?: number | null
  error?: string | null
  started_at?: string | null
}

export interface CloudBackupStatus {
  enabled: boolean
  ready: boolean
  mode?: string
  remote?: string
  error?: string
  quota?: { free: number; total: number }
  last_upload?: { status: string; at?: string }
}

export interface InviteItem {
  code: string
  role: UserRole
  role_label?: string
  used_count: number
  max_uses: number
  expires_at?: string | null
  note?: string
  redeemed_by?: string[]
  creator_name?: string | null
  status: 'active' | 'exhausted' | 'expired' | 'revoked'
}

export interface AdminUserItem {
  id: number
  username: string
  display_name?: string
  role: UserRole
  is_active: boolean
  inviter_name?: string | null
  invite_code?: string | null
  active_sessions?: number
  last_login_at?: string | null
}

export interface AuditEventItem {
  id: number
  ts: string
  actor_id?: number | null
  actor: string
  role: string
  action: string
  target: string
  ip: string
  result: string
  meta?: unknown
}

export interface AutoscaleStatus {
  enabled: boolean
  scale_up_ratio: number
  scale_up_cooldown: number
  idle_down_seconds: number
  min_host_avail_mb: number
  hosts_total: number
  hosts_online: number
  pinned_workers: number
  ephemeral_workers: number
  burst: {
    enabled: boolean
    provider: string
    max_instances: number
    active_instances: number
    instances: Array<{ worker_id: string; instance_id: string; provider?: string; status?: string }>
  }
}

export interface LiveConfig {
  autoscale: {
    enabled: boolean
    scale_up_ratio: number
    scale_up_cooldown: number
    idle_down_seconds: number
    min_host_avail_mb: number
    min_workers: number
    max_workers: number
  }
  elastic: {
    browser_idle_sleep_seconds: number
    low_battery_sleep_pct: number
    capacity_min: number
    capacity_max: number
    mem_per_slot_mb: number
    mem_reserve_mb: number
    cpu_high_pct: number
  }
  crawl: {
    max_pages: number
    detail_interval_seconds: number
    rate_limit_enabled: boolean
    rate_limit_rps: number
    rate_limit_burst: number
    rate_limit_jitter: number
    block_cooldown_base: number
    block_cooldown_max: number
    fallback_worker: boolean
    fallback_always: boolean
    fallback_capacity: number
  }
  burst: {
    enabled: boolean
    provider: 'webhook' | 'fly' | string
    max_instances: number
    cooldown_seconds: number
    worker_capacity: number
    spawn_url: string
    destroy_url: string
    fly_app: string
    fly_image: string
    fly_region: string
    fly_memory_mb: number
    fly_cpus: number
    api_token_configured: boolean
    api_token?: string
  }
}

export interface PatrolReport {
  status: 'healthy' | 'warning' | 'critical' | string
  checked_at: string
  summary: {
    workers_total: number
    workers_online: number
    hosts_total: number
    hosts_online: number
    pending: number
    leased: number
    dead: number
    burst_active: number
  }
  issues: Array<{ code: string; severity: string; target: string; message: string }>
  actions: Array<{ action: string; target: string; detail: string }>
  notified: boolean
}

export interface PatrolStatusResponse {
  enabled: boolean
  interval_seconds: number
  last_report: PatrolReport | null
  history: Array<{
    id: number
    status: string
    issues_count: number
    actions_count: number
    notified: number
    created_at: string
    report: PatrolReport
  }>
}

export interface PerformanceSpan {
  name: string
  count: number
  errors: number
  total_ms: number
  avg_ms: number
  p50_ms: number
  p95_ms: number
  p99_ms: number
  max_ms: number
  last_ms: number
  last_at: number
}

export interface PerformanceSlowEvent {
  name: string
  ms: number
  ok: boolean
  at: number
}

export interface PerformanceMemorySample {
  at: number
  rss_mb: number
  rss_peak_mb: number
  heap_mb: number
  anon_mb: number
  db_mb: number
  file_mb: number
  other_mb: number
}

export interface PerformanceSnapshot {
  enabled: boolean
  uptime_seconds: number
  slow_threshold_ms: number
  span_count: number
  process: {
    threads?: number
    rss_mb?: number
    rss_peak_mb?: number
    cpu_percent?: number
  }
  memory_history?: PerformanceMemorySample[]
  spans: PerformanceSpan[]
  recent_slow: PerformanceSlowEvent[]
}
