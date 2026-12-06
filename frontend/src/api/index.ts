import { apiRequest } from './client'
import type {
  AccountComparablesResponse,
  AccountsResponse,
  AdaptiveMode,
  AdaptiveStatus,
  AdminUserItem,
  AgentOption,
  AuditEventItem,
  AuthResponse,
  AuthStatus,
  AutoscaleStatus,
  BackupItem,
  BackupProgress,
  BargainsResponse,
  CrawlSource,
  CrawlSourceListResponse,
  CrawlDiagnostics,
  CrawlTarget,
  CredentialStatus,
  HostNode,
  HotPick,
  InviteItem,
  LiveConfig,
  MarketOverview,
  MappingsResponse,
  OverviewResponse,
  PatrolReport,
  PatrolStatusResponse,
  PerformanceSnapshot,
  PriceTrendPoint,
  ProxyPoolEndpoint,
  ProxyPoolStatus,
  ReauthResponse,
  ReleaseManifest,
  SchedulerMetricsResponse,
  SchedulerWindow,
  TaskDetail,
  TasksResponse,
  TotpSetupResponse,
  UpdateState,
  UserDevice,
  UserRole,
  ValuationData,
  WorkerNode,
} from '@/types/api'

async function downloadTicket(
  scope: 'backup-download' | 'export',
  reauthToken: string,
): Promise<string> {
  const res = await apiRequest<{ ticket: string; expires_in_secs: number }>(
    '/api/download-ticket',
    {
      method: 'POST',
      body: { scope },
      headers: { 'X-Reauth': reauthToken },
    },
  )
  return res.ticket
}

function downloadViaAnchor(url: string, fallbackName: string): void {
  const anchor = document.createElement('a')
  anchor.href = url
  anchor.download = fallbackName
  document.body.appendChild(anchor)
  anchor.click()
  anchor.remove()
}

export const authApi = {
  status: () => apiRequest<AuthStatus>('/api/auth/status', { skipAuthRedirect: true }),
  me: () => apiRequest<AuthResponse>('/api/auth/me', { skipAuthRedirect: true }),
  bootstrap: (payload: { username: string; display_name: string; password: string }) =>
    apiRequest<AuthResponse>('/api/auth/bootstrap', {
      method: 'POST',
      body: payload,
      skipAuthRedirect: true,
    }),
  login: (payload: { username: string; password: string; totp_code?: string }) =>
    apiRequest<AuthResponse>('/api/auth/login', {
      method: 'POST',
      body: payload,
      skipAuthRedirect: true,
    }),
  register: (payload: {
    invite_code: string
    username: string
    display_name: string
    password: string
  }) =>
    apiRequest<AuthResponse>('/api/auth/register', {
      method: 'POST',
      body: payload,
      skipAuthRedirect: true,
    }),
  logout: () => apiRequest<{ ok: boolean }>('/api/auth/logout', { method: 'POST', skipAuthRedirect: true }),
  changePassword: (payload: { old_password: string; new_password: string }) =>
    apiRequest<{ ok: boolean }>('/api/auth/password', { method: 'POST', body: payload }),
  totpSetup: () =>
    apiRequest<TotpSetupResponse>('/api/auth/totp/setup', { method: 'POST' }),
  totpConfirm: (payload: { code: string }) =>
    apiRequest<{ ok: boolean; recovery_codes?: string[] }>('/api/auth/totp/confirm', {
      method: 'POST',
      body: payload,
    }),
  reauth: (payload: { scope: string; code?: string; password?: string }) =>
    apiRequest<ReauthResponse>('/api/auth/reauth', { method: 'POST', body: payload }),
  devices: () => apiRequest<{ items: UserDevice[] }>('/api/auth/devices'),
  approveDevice: (payload: { device_id: string; label?: string }, reauthToken: string) =>
    apiRequest<{ device_record_id: number }>('/api/auth/devices/approve', {
      method: 'POST',
      body: payload,
      headers: { 'X-Reauth': reauthToken },
    }),
  revokeDevice: (deviceId: number, reauthToken: string) =>
    apiRequest<{ ok: boolean }>(`/api/auth/devices/${deviceId}`, {
      method: 'DELETE',
      headers: { 'X-Reauth': reauthToken },
    }),
}

export const accountsApi = {
  mappings: () => apiRequest<MappingsResponse>('/api/mappings', { cache: 'default' }),
  agents: (game: string) => {
    const q = game ? `?game=${encodeURIComponent(game)}` : ''
    return apiRequest<{ items: AgentOption[] }>(`/api/agents${q}`)
  },
  list: (params: URLSearchParams, signal?: AbortSignal) =>
    apiRequest<AccountsResponse>(`/api/accounts?${params.toString()}`, { signal }),
  favorite: (accountId: number, on: boolean) =>
    apiRequest<{ ok: boolean }>(`/api/favorites/${accountId}`, {
      method: on ? 'POST' : 'DELETE',
    }),
}

export const bargainsApi = {
  list: (
    game: string,
    opts: {
      minPrice: number
      maxPrice?: number | string
      includeRisky: boolean
      sortBy: string
      refresh?: boolean
      source?: string
      keyword?: string
      filters?: string
      favorite?: boolean
    },
    signal?: AbortSignal,
  ) => {
    const params = new URLSearchParams({
      limit: '20',
      min_price: String(opts.minPrice),
      include_risky: opts.includeRisky ? 'true' : 'false',
      sort_by: opts.sortBy || 'composite',
    })
    if (opts.maxPrice !== undefined && opts.maxPrice !== '') {
      params.set('max_price', String(opts.maxPrice))
    }
    if (opts.source) params.set('source', opts.source)
    if (opts.keyword) params.set('keyword', opts.keyword)
    if (opts.filters) params.set('filters', opts.filters)
    if (opts.favorite) params.set('favorite', '1')
    if (opts.refresh) params.set('refresh', 'true')
    return apiRequest<BargainsResponse>(
      `/api/games/${encodeURIComponent(game)}/bargains?${params.toString()}`,
      { signal },
    )
  },
  valuation: (accountId: number) =>
    apiRequest<ValuationData>(`/api/accounts/${encodeURIComponent(accountId)}/valuation`),
  comparables: (accountId: number) =>
    apiRequest<AccountComparablesResponse>(
      `/api/accounts/${encodeURIComponent(accountId)}/comparables`,
    ),
}

export const gameApi = {
  market: (game: string, days = 30, fresh = false) =>
    apiRequest<MarketOverview>(
      `/api/games/${encodeURIComponent(game)}/market?days=${days}${fresh ? '&fresh=true' : ''}`,
    ),
  priceTrend: (
    game: string,
    opts: {
      days?: number
      agent?: string
      constellationMin?: number
      refineMin?: number
      source?: string
      keyword?: string
      minPrice?: string | number
      maxPrice?: string | number
      filters?: string
    },
  ) => {
    const params = new URLSearchParams({ days: String(opts.days ?? 30) })
    if (opts.agent) {
      params.set('agent', opts.agent)
      params.set('constellation_min', String(opts.constellationMin ?? 0))
      params.set('refine_min', String(opts.refineMin ?? 0))
    }
    if (opts.source) params.set('source', opts.source)
    if (opts.keyword) params.set('keyword', opts.keyword)
    if (opts.minPrice !== undefined && opts.minPrice !== '') {
      params.set('min_price', String(opts.minPrice))
    }
    if (opts.maxPrice !== undefined && opts.maxPrice !== '') {
      params.set('max_price', String(opts.maxPrice))
    }
    if (opts.filters) params.set('filters', opts.filters)
    return apiRequest<{ items: PriceTrendPoint[] }>(
      `/api/games/${encodeURIComponent(game)}/price-trend?${params.toString()}`,
    )
  },
}

export const clusterApi = {
  overview: () => apiRequest<OverviewResponse>('/api/overview', {}),
  leader: () =>
    apiRequest<{ instance_id?: string; leader?: string; is_leader?: boolean; mode?: string }>(
      '/api/cluster/leader',
      {},
    ),
  nodes: () => apiRequest<WorkerNode[]>('/api/nodes'),
  hosts: () => apiRequest<HostNode[]>('/api/hosts', {}),
  autoscale: () => apiRequest<AutoscaleStatus>('/api/cluster/autoscale', {}),
  patrolStatus: () => apiRequest<PatrolStatusResponse>('/api/patrol/status', {}),
  runPatrol: (opts?: { force_notify?: boolean; test_alert?: boolean }) =>
    apiRequest<{ ok: boolean; test_alert?: boolean; report?: PatrolReport }>('/api/patrol/run', {
      method: 'POST',
      body: opts || {},
    }),
  liveConfig: () => apiRequest<LiveConfig>('/api/config/live', {}),
  saveLiveConfig: (patch: Partial<LiveConfig>) =>
    apiRequest<{ ok: boolean; broadcasted: number; config: LiveConfig }>('/api/config/live', {
      method: 'PUT',
      body: patch,
    }),
  scaleHost: (hostId: string, action: 'spawn' | 'stop', workerId?: string) =>
    apiRequest<{ ok: boolean; action: string; worker_id: string }>(
      `/api/hosts/${encodeURIComponent(hostId)}/scale`,
      {
        method: 'POST',
        body: { action, ...(workerId ? { worker_id: workerId } : {}) },
      },
    ),
  setNodeType: (workerId: string, nodeType: string) =>
    apiRequest<{ ok: boolean }>(`/api/nodes/${encodeURIComponent(workerId)}/node_type`, {
      method: 'POST',
      body: { node_type: nodeType },
    }),
  deleteNode: (workerId: string) =>
    apiRequest<{ ok: boolean; online?: boolean }>(`/api/nodes/${encodeURIComponent(workerId)}`, {
      method: 'DELETE',
    }),
  drainNode: (workerId: string) =>
    apiRequest<{ ok: boolean; action: string; worker_id: string }>(
      `/api/nodes/${encodeURIComponent(workerId)}/drain`,
      { method: 'POST' },
    ),
  execNode: (workerId: string, command: string, timeout = 30, reauthToken?: string) =>
    apiRequest<{ exit_code: number; stdout: string; stderr: string }>(
      `/api/nodes/${encodeURIComponent(workerId)}/exec`,
      {
        method: 'POST',
        body: { command, timeout },
        headers: reauthToken ? { 'X-Reauth': reauthToken } : undefined,
      },
    ),
  tasks: (limit = 100, opts?: { status?: string; source?: string }) => {
    const qs = new URLSearchParams({ limit: String(limit) })
    if (opts?.status && opts.status !== 'all') qs.set('status', opts.status)
    if (opts?.source && opts.source !== 'all') qs.set('source', opts.source)
    return apiRequest<TasksResponse>(`/api/tasks?${qs.toString()}`, {})
  },
  taskDetail: (id: number) => apiRequest<TaskDetail>(`/api/tasks/${id}`, {}),
  schedulerMetrics: (window: SchedulerWindow = '1h') =>
    apiRequest<SchedulerMetricsResponse>(
      `/api/scheduler/metrics?window=${encodeURIComponent(window)}`,
      {},
    ),
  setCrawlTarget: (payload: {
    source: string
    game_id: string
    platform?: string
    enabled?: boolean
    mode?: 'forward' | 'backward'
    action?: 'pause' | 'resume' | 'stop' | 'restart' | 'skip'
  }) =>
    apiRequest<{ ok: boolean; target?: CrawlTarget }>('/api/crawl-targets', {
      method: 'PUT',
      body: payload,
    }),
  crawlSources: () =>
    apiRequest<CrawlSourceListResponse>('/api/crawl-sources', {}),
  updateCrawlSource: (
    source: string,
    payload: {
      enabled?: boolean
      name?: string
      require_proxy?: boolean
      rate_ms?: number
      lease_per_worker?: boolean
    },
  ) =>
    apiRequest<{
      ok: boolean
      source: Pick<
        CrawlSource,
        | 'source'
        | 'name'
        | 'enabled'
        | 'platform'
        | 'credential_id'
        | 'require_proxy'
        | 'rate_ms'
        | 'lease_per_worker'
        | 'updated_at'
      >
    }>(
      `/api/crawl-sources/${encodeURIComponent(source)}`,
      { method: 'PUT', body: payload },
    ),
  clearSourceCooldown: (source: string) =>
    apiRequest<{ ok: boolean; source: string }>(
      `/api/crawl-sources/${encodeURIComponent(source)}/cooldown/clear`,
      { method: 'POST' },
    ),
  resumeCrawlSource: (source: string) =>
    apiRequest<{
      ok: boolean
      source: string
      health: { state: string; reason: string; consecutive_failures: number }
    }>(`/api/crawl-sources/${encodeURIComponent(source)}/resume`, {
      method: 'POST',
    }),
  addCrawlGame: (source: string, gameId: string) =>
    apiRequest<{ ok: boolean; game_id: string; platform: string }>(
      `/api/crawl-sources/${encodeURIComponent(source)}/games`,
      { method: 'POST', body: { game_id: gameId } },
    ),
  deleteCrawlGame: (source: string, gameId: string) =>
    apiRequest<{ ok: boolean; removed: boolean }>(
      `/api/crawl-sources/${encodeURIComponent(source)}/games/${encodeURIComponent(gameId)}`,
      { method: 'DELETE' },
    ),
  credentialStatus: (source: string) =>
    apiRequest<CredentialStatus>(
      `/api/crawl-sources/${encodeURIComponent(source)}/credential`,
      {},
    ),
  saveCredential: (
    source: string,
    payload: { cookie?: string; refresh_token?: string; base_version?: number },
    reauthToken?: string,
  ) =>
    apiRequest<{ ok: boolean; credential_configured: boolean; version: number }>(
      `/api/crawl-sources/${encodeURIComponent(source)}/credential`,
      {
        method: 'PUT',
        body: payload,
        headers: reauthToken ? { 'X-Reauth': reauthToken } : undefined,
      },
    ),
  proxyPool: () => apiRequest<ProxyPoolStatus>('/api/proxy-pool', {}),
  saveProxyPool: (payload: { enabled?: boolean; fallback?: 'direct' | 'static' | 'raise' }) =>
    apiRequest<{ ok: boolean; sent: number; persisted?: boolean; proxy: ProxyPoolStatus }>(
      '/api/proxy-pool',
      { method: 'PUT', body: payload },
    ),
  saveProxyPools: (pools: ProxyPoolEndpoint[]) =>
    apiRequest<{ ok: boolean; sent: number; persisted?: boolean; proxy: ProxyPoolStatus }>(
      '/api/proxy-pool',
      { method: 'PUT', body: { pools } },
    ),
  crawlDiagnostics: (window = '1h') =>
    apiRequest<CrawlDiagnostics>(
      `/api/diagnostics/crawl?window=${encodeURIComponent(window)}`,
      {},
    ),
  saveDailyBudget: (limit: number) =>
    apiRequest<{ daily_proxy_budget: number }>('/api/settings', {
      method: 'PUT',
      body: { daily_proxy_budget: limit },
    }),
  adaptiveStatus: () => apiRequest<AdaptiveStatus>('/api/adaptive', {}),
  setAdaptiveEnabled: (enabled: boolean) =>
    apiRequest<{ enabled: boolean }>('/api/adaptive', {
      method: 'PUT',
      body: { enabled },
    }),
  saveAdaptiveSource: (
    source: string,
    payload: { mode?: AdaptiveMode; target_block_rate?: number; ceiling_interval_ms?: number },
  ) =>
    apiRequest<{
      source: string
      mode: AdaptiveMode
      target_block_rate: number
      ceiling_interval_ms: number | null
    }>(`/api/adaptive/${encodeURIComponent(source)}`, { method: 'PUT', body: payload }),
  invalidateProxy: (egress: string, reason = 'manual') =>
    apiRequest<{ ok: boolean; removed: boolean; proxy: ProxyPoolStatus }>(
      '/api/proxy-pool/invalidate',
      { method: 'POST', body: { egress, reason } },
    ),
  refreshRuntime: () =>
    apiRequest<{ ok: boolean; sent: number }>('/api/runtime/refresh', {
      method: 'POST',
    }),
  releaseLatest: () => apiRequest<ReleaseManifest>('/api/release/latest', {}),
  clusterUpdates: () => apiRequest<UpdateState>('/api/cluster/updates', {}),
  triggerUpdate: (target: 'canary' | 'all' | string, reauthToken?: string) =>
    apiRequest<UpdateState>('/api/cluster/update', {
      method: 'POST',
      body: { target },
      headers: reauthToken ? { 'X-Reauth': reauthToken } : undefined,
    }),
  performance: () => apiRequest<PerformanceSnapshot>('/api/performance', {}),
  settings: () =>
    apiRequest<{ query_window_days: number; hot_picks: Record<string, HotPick[]> }>('/api/settings'),
  saveSettings: (
    queryWindowDays: number,
    hotPicks?: Record<string, HotPick[]>,
  ) =>
    apiRequest<{ query_window_days: number; hot_picks: Record<string, HotPick[]> }>(
      '/api/settings',
      {
        method: 'PUT',
        body: { query_window_days: queryWindowDays, ...(hotPicks ? { hot_picks: hotPicks } : {}) },
      },
    ),
  backups: () => apiRequest<{ items: BackupItem[] }>('/api/admin/backups', {}),
  createBackup: () =>
    apiRequest<{ started: boolean }>('/api/admin/backup', {
      method: 'POST',
    }),
  backupStatus: () =>
    apiRequest<BackupProgress>('/api/admin/backup/status', {}),
  deleteBackup: (name: string) =>
    apiRequest<{ ok: boolean }>(`/api/admin/backups/${encodeURIComponent(name)}`, {
      method: 'DELETE',
    }),
  downloadBackup: async (name: string, reauthToken?: string) => {
    if (!reauthToken) throw new Error('需要二次验证后才能下载备份')
    const ticket = await downloadTicket('backup-download', reauthToken)
    downloadViaAnchor(
      `/api/admin/backups/${encodeURIComponent(name)}?ticket=${encodeURIComponent(ticket)}`,
      name,
    )
  },
  exportAccounts: async (params: URLSearchParams, format: string, reauthToken?: string) => {
    if (!reauthToken) throw new Error('需要二次验证后才能导出')
    const ticket = await downloadTicket('export', reauthToken)
    params.set('ticket', ticket)
    downloadViaAnchor(`/api/export/accounts?${params.toString()}`, `accounts.${format}`)
  },
}

export const adminApi = {
  invites: (params?: { status?: string; q?: string; page?: number; page_size?: number }) => {
    const search = new URLSearchParams()
    if (params?.status && params.status !== 'all') search.set('status', params.status)
    if (params?.q?.trim()) search.set('q', params.q.trim())
    if (params?.page) search.set('page', String(params.page))
    if (params?.page_size) search.set('page_size', String(params.page_size))
    const suffix = search.toString()
    return apiRequest<{ items: InviteItem[]; total: number; page: number; page_size: number }>(
      `/api/admin/invites${suffix ? `?${suffix}` : ''}`,
    )
  },
  createInvite: (payload: {
    role: UserRole
    max_uses: number
    expires_days: number
    note: string
  }) => apiRequest<InviteItem>('/api/admin/invites', { method: 'POST', body: payload }),
  revokeInvite: (code: string) =>
    apiRequest<{ ok: boolean }>(`/api/admin/invites/${encodeURIComponent(code)}`, {
      method: 'DELETE',
    }),
  deleteInvite: (code: string) =>
    apiRequest<{ ok: boolean }>(`/api/admin/invites/${encodeURIComponent(code)}/purge`, {
      method: 'DELETE',
    }),
  users: (params?: {
    q?: string
    role?: string
    status?: string
    page?: number
    page_size?: number
  }) => {
    const search = new URLSearchParams()
    if (params?.q?.trim()) search.set('q', params.q.trim())
    if (params?.role && params.role !== 'all') search.set('role', params.role)
    if (params?.status && params.status !== 'all') search.set('status', params.status)
    if (params?.page) search.set('page', String(params.page))
    if (params?.page_size) search.set('page_size', String(params.page_size))
    const suffix = search.toString()
    return apiRequest<{ items: AdminUserItem[]; total: number; page: number; page_size: number }>(
      `/api/admin/users${suffix ? `?${suffix}` : ''}`,
    )
  },
  audit: (params?: {
    page?: number
    page_size?: number
    action?: string
    role?: string
    q?: string
    days?: number
  }) => {
    const search = new URLSearchParams()
    if (params?.page) search.set('page', String(params.page))
    if (params?.page_size) search.set('page_size', String(params.page_size))
    if (params?.action && params.action !== 'all') search.set('action', params.action)
    if (params?.role && params.role !== 'all') search.set('role', params.role)
    if (params?.q?.trim()) search.set('q', params.q.trim())
    if (params?.days) search.set('days', String(params.days))
    const suffix = search.toString()
    return apiRequest<{ items: AuditEventItem[]; total: number; page: number; page_size: number }>(
      `/api/admin/audit${suffix ? `?${suffix}` : ''}`,
    )
  },
  createUser: (payload: {
    username: string
    password: string
    role: 'admin' | 'tenant'
    display_name?: string
  }) =>
    apiRequest<{ id: number; username: string; role: string }>('/api/admin/users', {
      method: 'POST',
      body: payload,
    }),
  updateUser: (userId: number, payload: { role?: UserRole; is_active?: boolean }) =>
    apiRequest<{ ok: boolean }>(`/api/admin/users/${userId}`, { method: 'PATCH', body: payload }),
  resetPassword: (userId: number, password: string) =>
    apiRequest<{ ok: boolean }>(`/api/admin/users/${userId}/reset-password`, {
      method: 'POST',
      body: { password },
    }),
  kickUser: (userId: number) =>
    apiRequest<{ ok: boolean }>(`/api/admin/users/${userId}/kick`, { method: 'POST' }),
}

