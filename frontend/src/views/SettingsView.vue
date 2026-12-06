<script setup lang="ts">
import { computed, onMounted, shallowRef } from 'vue'
import DeviceManagerModal from '@/components/auth/DeviceManagerModal.vue'
import IosSegmented from '@/components/common/IosSegmented.vue'
import { requestReauth } from '@/auth/reauth'
import { clusterApi } from '@/api'
import { usePolling } from '@/composables/usePolling'
import { useAppStore } from '@/stores/app'
import { useAuthStore } from '@/stores/auth'
import { useMappingsStore } from '@/stores/mappings'
import type {
  AutoscaleStatus,
  BackupItem,
  BackupProgress,
  HostNode,
  LiveConfig,
  PatrolStatusResponse,
  PerformanceSnapshot,
  PerformanceSpan,
  ProxyPoolEndpoint,
  ReleaseManifest,
  UpdateState,
  WorkerNode,
} from '@/types/api'
import { fmtSize, fmtUtcCst } from '@/utils/format'

const app = useAppStore()
const auth = useAuthStore()
const mappings = useMappingsStore()
const deviceModalOpen = shallowRef(false)

const settingsTab = shallowRef<'general' | 'cluster' | 'runtime' | 'data' | 'perf'>('general')
const SETTINGS_TABS = [
  { value: 'general', label: '常规与安全' },
  { value: 'cluster', label: '更新与伸缩' },
  { value: 'runtime', label: '运行配置' },
  { value: 'data', label: '代理与备份' },
  { value: 'perf', label: '性能诊断' },
] as const

// 集群连接状态（凭据 = 当前登录会话，不再使用本地 token）
const connected = shallowRef(false)
const leaderInfo = shallowRef<{
  instance_id?: string
  leader?: string
  mode?: string
  workers?: number
}>({})

// Release & rolling update
const release = shallowRef<ReleaseManifest | null>(null)
const updateState = shallowRef<UpdateState | null>(null)
const nodes = shallowRef<WorkerNode[]>([])
const hosts = shallowRef<HostNode[]>([])
const autoscale = shallowRef<AutoscaleStatus | null>(null)
const scalingHost = shallowRef<string | null>(null)
const liveCfg = shallowRef<LiveConfig | null>(null)
const liveTab = shallowRef<'autoscale' | 'elastic' | 'crawl' | 'burst'>('autoscale')
const savingLive = shallowRef(false)
const patrol = shallowRef<PatrolStatusResponse | null>(null)
const runningPatrol = shallowRef(false)
const triggeringUpdate = shallowRef(false)

// Query window
const windowDays = shallowRef(30)
const savingWindow = shallowRef(false)

// Proxy pool APIs
const proxyPools = shallowRef<ProxyPoolEndpoint[]>([])
const proxyPaused = shallowRef(false)
const proxyPauseSeconds = shallowRef(0)
const savingProxyPools = shallowRef(false)
const newPoolName = shallowRef('')
const newPoolUrl = shallowRef('')

// Backups & export
const backups = shallowRef<BackupItem[]>([])
const creatingBackup = shallowRef(false)
const backupJob = shallowRef<BackupProgress | null>(null)
const confirmDeleteBackup = shallowRef<string | null>(null)
const BACKUP_STAGE_TEXT: Record<string, string> = {
  snapshot: '生成快照',
  verify: '校验快照',
  compress: '压缩中',
  done: '完成',
  failed: '失败',
}
const backupStageText = computed(() => {
  const job = backupJob.value
  if (!job) return '准备中…'
  return `${BACKUP_STAGE_TEXT[job.stage] || job.stage} ${job.percent}%`
})
const exportFormat = shallowRef<'csv' | 'json'>('csv')
const exportScope = shallowRef<'active' | 'all'>('active')
const exporting = shallowRef(false)

// Performance metrics
const perfSnap = shallowRef<PerformanceSnapshot | null>(null)
const perfLoading = shallowRef(false)
const perfTab = shallowRef<'spans' | 'slow'>('spans')
const perfSort = shallowRef<'total' | 'p95' | 'max' | 'count' | 'errors'>('total')
const perfFilter = shallowRef('')
const perfSortOptions = [
  { key: 'total', label: '总耗时' },
  { key: 'p95', label: 'p95' },
  { key: 'max', label: '最大' },
  { key: 'count', label: '次数' },
  { key: 'errors', label: '错误' },
] as const

const filteredSpans = computed(() => {
  const q = perfFilter.value.trim().toLowerCase()
  const pick = (row: PerformanceSpan): number => {
    switch (perfSort.value) {
      case 'p95': return row.p95_ms
      case 'max': return row.max_ms
      case 'count': return row.count
      case 'errors': return row.errors
      default: return row.total_ms
    }
  }
  return (perfSnap.value?.spans || [])
    .filter((row) => !q || row.name.toLowerCase().includes(q))
    .slice()
    .sort((a, b) => pick(b) - pick(a))
    .slice(0, 80)
})

function fmtMs(value: number): string {
  if (value >= 100) return Math.round(value).toString()
  if (value >= 10) return value.toFixed(1)
  return value.toFixed(2)
}

function fmtUptime(seconds: number): string {
  const h = Math.floor(seconds / 3600)
  const m = Math.floor((seconds % 3600) / 60)
  if (h) return `${h}h${m}m`
  if (m) return `${m}m`
  return `${Math.round(seconds)}s`
}

const memoryNowMb = computed(() => perfSnap.value?.process.rss_mb ?? null)
const memoryPeakMb = computed(() => perfSnap.value?.process.rss_peak_mb ?? null)

const MEMORY_SERIES = [
  { key: 'heap_mb', label: '堆', color: 'var(--accent)' },
  { key: 'anon_mb', label: '匿名/arena', color: 'var(--orange-fill)' },
  { key: 'db_mb', label: 'SQLite 映射', color: 'var(--green-fill)' },
  { key: 'file_mb', label: '二进制/库', color: '#7c9cff' },
  { key: 'other_mb', label: '其他', color: 'var(--faint)' },
] as const

const memorySeries = computed(() => {
  const history = perfSnap.value?.memory_history || []
  if (history.length < 2) return []
  const width = 600
  const height = 52
  const top = 4
  const totals = history.map((point) =>
    MEMORY_SERIES.reduce((sum, series) => sum + (point[series.key] || 0), 0),
  )
  const max = Math.max(...totals, 1)
  const x = (index: number) => (index / (history.length - 1)) * width
  const y = (value: number) => top + height - (value / max) * height
  const cumulative = history.map(() => 0)
  return MEMORY_SERIES.map((series) => {
    const upper = history.map((point, index) => cumulative[index] + (point[series.key] || 0))
    const upperPoints = history.map(
      (_, index) => `${x(index).toFixed(1)},${y(upper[index]).toFixed(1)}`,
    )
    const lowerPoints = history
      .map((_, index) => `${x(index).toFixed(1)},${y(cumulative[index]).toFixed(1)}`)
      .reverse()
    for (let index = 0; index < history.length; index += 1) cumulative[index] = upper[index]
    return {
      ...series,
      current: history[history.length - 1][series.key] || 0,
      path: `M ${upperPoints.join(' L ')} L ${lowerPoints.join(' L ')} Z`,
    }
  })
})

function fmtClock(ts: number): string {
  return new Date(ts * 1000).toLocaleTimeString('zh-CN', { hour12: false })
}

async function refreshPerformance(): Promise<void> {
  perfLoading.value = true
  try {
    perfSnap.value = await clusterApi.performance()
  } catch {
    /* 性能面板不可用时保持旧数据 */
  } finally {
    perfLoading.value = false
  }
}

const sortedUpdateHosts = computed(() => {
  const rank = (s: HostNode['status']) => (s === 'online' ? 0 : 1)
  return hosts.value
    .filter((h) => h && h.host_id)
    .slice()
    .sort((a, b) => rank(a.status) - rank(b.status) || a.host_id.localeCompare(b.host_id))
})

const pendingUpdateCount = computed(() => {
  const latest = release.value?.version
  if (!latest) return 0
  return sortedUpdateHosts.value.filter(
    (h) => h.status === 'online' && h.version !== latest,
  ).length
})

const updateStatusLine = computed(() => {
  const u = updateState.value
  const latest = release.value?.version || '—'
  if (u?.version) {
    if (u.status === 'skipped') return `全部机器已是最新（${latest}），已跳过`
    const extra = u.canary_worker ? ` · 金丝雀 ${u.canary_worker}` : ''
    const err = u.error ? ` · ${u.error}` : ''
    const tail = pendingUpdateCount.value === 0 ? ' · 全部机器已是最新' : ''
    return `${u.version} · ${u.status}${extra}${err}${tail}`
  }
  return pendingUpdateCount.value === 0
    ? `全部机器已是最新（${latest}），无需更新`
    : `有 ${pendingUpdateCount.value} 台在线机器待更新`
})

function hostSuffix(h: HostNode): string {
  if (h.status !== 'online') return ' · 离线'
  return h.platform ? ` · ${h.platform}` : ''
}

async function refreshCluster(): Promise<void> {
  try {
    const [ldr, nd, hlist, auto, live, pat] = await Promise.all([
      clusterApi.leader(),
      clusterApi.nodes(),
      clusterApi.hosts().catch(() => [] as HostNode[]),
      clusterApi.autoscale().catch(() => null),
      clusterApi.liveConfig().catch(() => null),
      clusterApi.patrolStatus().catch(() => null),
    ])
    connected.value = true
    nodes.value = nd
    hosts.value = hlist
    autoscale.value = auto
    if (live) liveCfg.value = structuredClone(live)
    if (pat) patrol.value = pat
    leaderInfo.value = {
      instance_id: ldr.instance_id,
      leader: ldr.leader,
      mode: ldr.mode,
      workers: nd.filter(
        (n) => n.status === 'online' || n.status === 'sleeping' || n.status === 'updating',
      ).length,
    }
  } catch {
    connected.value = false
  }
}

async function refreshRelease(): Promise<void> {
  try {
    const [rel, upd, nd, hlist] = await Promise.all([
      clusterApi.releaseLatest(),
      clusterApi.clusterUpdates(),
      clusterApi.nodes(),
      clusterApi.hosts().catch(() => [] as HostNode[]),
    ])
    release.value = rel
    updateState.value = upd
    nodes.value = nd
    hosts.value = hlist
  } catch {
    /* ignore */
  }
}

async function refreshBackups(): Promise<void> {
  try {
    const res = await clusterApi.backups()
    backups.value = res.items || []
  } catch {
    /* ignore */
  }
}

async function refreshProxyPools(): Promise<void> {
  try {
    const res = await clusterApi.proxyPool()
    proxyPools.value = (res.pools || []).map((pool) => ({ ...pool }))
    proxyPaused.value = Boolean(res.paused)
    proxyPauseSeconds.value = res.pause_seconds_remaining ?? 0
  } catch {
    /* ignore */
  }
}

function addProxyPool(): void {
  const url = newPoolUrl.value.trim()
  if (!url) return
  if (!/^https?:\/\//.test(url)) {
    app.notify('代理 API 必须是 http(s) URL', 'err')
    return
  }
  proxyPools.value = [
    ...proxyPools.value,
    {
      id: `pool-${Date.now()}`,
      name: newPoolName.value.trim() || `代理池 ${proxyPools.value.length + 1}`,
      url,
      enabled: true,
    },
  ]
  newPoolName.value = ''
  newPoolUrl.value = ''
}

function removeProxyPool(id: string): void {
  proxyPools.value = proxyPools.value.filter((pool) => pool.id !== id)
}

async function onSaveProxyPools(): Promise<void> {
  savingProxyPools.value = true
  try {
    const res = await clusterApi.saveProxyPools(proxyPools.value)
    proxyPools.value = (res.proxy.pools || []).map((pool) => ({ ...pool }))
    app.notify(`代理池已保存并下发 ${res.sent} 个节点`, 'ok')
  } catch (e) {
    app.notify(`保存失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  } finally {
    savingProxyPools.value = false
  }
}

async function loadAll(): Promise<void> {
  await Promise.all([
    refreshCluster(),
    refreshRelease(),
    refreshBackups(),
    refreshProxyPools(),
    refreshPerformance(),
    mappings.ensureLoaded().catch(() => {}),
    clusterApi
      .settings()
      .then((s) => {
        windowDays.value = s.query_window_days
      })
      .catch(() => {}),
  ])
}

usePolling(refreshRelease, { intervalMs: 6_000, immediate: false })
usePolling(refreshPerformance, { intervalMs: 10_000, immediate: false })

onMounted(() => {
  void loadAll()
})

async function onTriggerUpdate(target: 'canary' | 'all'): Promise<void> {
  triggeringUpdate.value = true
  try {
    const grant = await requestReauth('ota-push', '推送热更新')
    await clusterApi.triggerUpdate(target, grant)
    app.notify(target === 'canary' ? '已下发灰度更新，节点进入「更新中」' : '已下发全量滚动更新', 'ok')
    await refreshRelease()
  } catch (e) {
    if (e instanceof Error && e.message === '已取消') return
    app.notify(e instanceof Error ? e.message : '触发更新失败', 'err')
  } finally {
    triggeringUpdate.value = false
  }
}

async function onSaveWindow(): Promise<void> {
  savingWindow.value = true
  try {
    const r = await clusterApi.saveSettings(Number(windowDays.value || 30))
    windowDays.value = r.query_window_days
    app.notify(`查询窗口已保存（${r.query_window_days} 天）`, 'ok')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '保存失败', 'err')
  } finally {
    savingWindow.value = false
  }
}

async function onQuickSpawnHost(h: HostNode): Promise<void> {
  scalingHost.value = h.host_id
  try {
    const res = await clusterApi.scaleHost(h.host_id, 'spawn')
    app.notify(`已向 ${h.name || h.host_id} 下发扩容指令 (${res.worker_id})`, 'ok')
    window.setTimeout(() => void refreshCluster(), 1200)
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '扩容失败', 'err')
  } finally {
    scalingHost.value = null
  }
}

async function onReloadLiveConfig(): Promise<void> {
  try {
    const live = await clusterApi.liveConfig()
    liveCfg.value = structuredClone(live)
    app.notify('已刷新当前生效配置', 'info')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '读取配置失败', 'err')
  }
}

async function onSaveLiveConfig(): Promise<void> {
  if (!liveCfg.value) return
  savingLive.value = true
  try {
    const res = await clusterApi.saveLiveConfig(liveCfg.value)
    liveCfg.value = structuredClone(res.config)
    autoscale.value = await clusterApi.autoscale().catch(() => autoscale.value)
    patrol.value = await clusterApi.patrolStatus().catch(() => patrol.value)
    app.notify(`配置已保存并实时下发给 ${res.broadcasted} 个在线节点`, 'ok')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '保存配置失败', 'err')
  } finally {
    savingLive.value = false
  }
}

async function onRunPatrol(): Promise<void> {
  runningPatrol.value = true
  try {
    const res = await clusterApi.runPatrol({ force_notify: false })
    const rep = res.report
    patrol.value = await clusterApi.patrolStatus().catch(() => patrol.value)
    app.notify(
      rep
        ? `巡检完成：${rep.status}（异常 ${rep.issues.length} 项，短路 ${rep.actions.length} 项）`
        : '巡检完成',
      rep?.status === 'critical' ? 'err' : rep?.status === 'warning' ? 'info' : 'ok',
    )
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '巡检执行失败', 'err')
  } finally {
    runningPatrol.value = false
  }
}

async function onCreateBackup(): Promise<void> {
  creatingBackup.value = true
  try {
    await clusterApi.createBackup()
    for (let attempt = 0; attempt < 240; attempt += 1) {
      const job = await clusterApi.backupStatus()
      backupJob.value = job
      if (!job.running) break
      await new Promise((resolve) => setTimeout(resolve, 500))
    }
    const job = backupJob.value
    if (job?.running) throw new Error('备份仍在后台执行，请稍后刷新查看')
    if (job?.error) throw new Error(job.error)
    app.notify(`备份完成 · ${fmtSize(job?.size ?? 0)} · ${job?.accounts ?? 0} 个账号`, 'ok')
    await refreshBackups()
  } catch (e) {
    app.notify(`备份失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  } finally {
    creatingBackup.value = false
  }
}

async function onDeleteBackup(name: string): Promise<void> {
  if (confirmDeleteBackup.value !== name) {
    confirmDeleteBackup.value = name
    window.setTimeout(() => {
      if (confirmDeleteBackup.value === name) confirmDeleteBackup.value = null
    }, 4000)
    return
  }
  confirmDeleteBackup.value = null
  try {
    await clusterApi.deleteBackup(name)
    app.notify(`已删除备份 ${name}`, 'ok')
    await refreshBackups()
  } catch (e) {
    app.notify(`删除失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  }
}

async function onExport(): Promise<void> {
  exporting.value = true
  try {
    const grant = await requestReauth('export', '导出账号数据')
    const params = new URLSearchParams({ format: exportFormat.value })
    if (exportScope.value !== 'all') params.set('is_active', '1')
    await clusterApi.exportAccounts(params, exportFormat.value, grant)
    app.notify('导出文件已开始下载', 'ok')
  } catch (e) {
    if (e instanceof Error && e.message === '已取消') return
    app.notify(`导出失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  } finally {
    exporting.value = false
  }
}

async function onDownloadBackup(name: string): Promise<void> {
  try {
    const grant = await requestReauth('backup-download', '下载备份')
    await clusterApi.downloadBackup(name, grant)
  } catch (e) {
    if (e instanceof Error && e.message === '已取消') return
    app.notify(`下载失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  }
}
</script>

<template>
  <section class="page">
    <div class="hero hero-split">
      <div>
        <h1>系统设置</h1>
        <p>安全验证、集群滚动热更新、动态运行参数与数据备份</p>
      </div>
      <div class="hero-actions">
        <span class="pill" :class="connected ? 'green' : 'red'">
          {{ connected ? '集群已连接' : '集群离线' }}
        </span>
      </div>
    </div>

    <div class="settings-nav">
      <IosSegmented v-model="settingsTab" :options="SETTINGS_TABS" aria-label="设置分区" />
    </div>

    <div class="settings-grid">
      <!-- 常规与安全 -->
      <template v-if="settingsTab === 'general'">
      <!-- 账号与安全 -->
      <div class="card">
        <div class="section-title">账号与安全</div>
        <div class="status-row">
          <span class="dot" :class="{ ok: auth.totpEnabled }" />
          <span>两步验证（TOTP）：{{ auth.totpEnabled ? '已开启' : '未绑定' }}</span>
        </div>
        <div class="btn-row">
          <button
            v-if="!auth.totpEnabled"
            type="button"
            class="btn-gold"
            @click="auth.openTotpSetup()"
          >
            绑定 TOTP
          </button>
          <button type="button" class="chip" @click="deviceModalOpen = true">
            管理设备
          </button>
        </div>
        <p class="faint note">批准新设备、撤销设备等敏感操作需要二次验证。</p>
      </div>

      <!-- 外观 -->
      <div class="card">
        <div class="section-title">外观</div>
        <div class="status-row">
          <span class="dot" :class="{ ok: app.splashEnabled }" />
          <span>开屏动画：{{ app.splashEnabled ? '已开启' : '已关闭' }}</span>
        </div>
        <div class="btn-row">
          <button type="button" class="chip" @click="app.setSplashEnabled(!app.splashEnabled)">
            {{ app.splashEnabled ? '关闭开屏动画' : '开启开屏动画' }}
          </button>
          <button type="button" class="chip" @click="app.replaySplash()">立即预览</button>
        </div>
        <p class="faint note">关闭后刷新页面不再播放开屏动画，仍可随时预览。</p>
      </div>

      <!-- Rolling Release Update -->
      </template>
      <template v-if="settingsTab === 'cluster'">
      <div class="card">
        <div class="section-title">
          <span>版本热更新</span>
          <span v-if="release?.artifacts" class="pill green mono right-pill">
            {{ Object.keys(release.artifacts).length }} 平台二进制
          </span>
        </div>
        <p class="faint mono rel-ver">可用发布：{{ release?.version || '—' }}</p>

        <div class="update-nodes">
          <div
            v-for="h in sortedUpdateHosts"
            :key="h.host_id"
            class="update-node"
            :class="{
              offline: h.status !== 'online',
              outdated:
                h.status === 'online' &&
                Boolean(release?.version) &&
                h.version !== release?.version,
            }"
          >
            <span class="name">{{ h.name || h.host_id }}</span>
            <span class="ver mono">{{ h.version || '—' }}{{ hostSuffix(h) }}</span>
          </div>
          <div v-if="!sortedUpdateHosts.length" class="faint">暂无机器</div>
        </div>

        <div class="btn-row">
          <button
            type="button"
            class="btn-gold"
            :disabled="pendingUpdateCount === 0 || triggeringUpdate"
            @click="onTriggerUpdate('canary')"
          >
            {{ pendingUpdateCount === 0 ? '已是最新' : '灰度 1 台' }}
          </button>
          <button
            type="button"
            class="chip"
            :disabled="pendingUpdateCount === 0 || triggeringUpdate"
            @click="onTriggerUpdate('all')"
          >
            {{ pendingUpdateCount === 0 ? '跳过更新' : '全量滚动' }}
          </button>
          <button type="button" class="chip" @click="refreshRelease">刷新</button>
        </div>
        <p class="faint note">{{ updateStatusLine }}</p>
      </div>

      <!-- Query Window -->
      </template>
      <template v-if="settingsTab === 'general'">
      <div class="card">
        <div class="section-title">查询窗口</div>
        <div class="field win-field">
          <label for="set-window">天数</label>
          <input id="set-window" v-model.number="windowDays" type="number" min="1" max="365" class="mono" />
        </div>
        <div class="chips preset-chips">
          <button
            v-for="d in [7, 30, 90, 365]"
            :key="d"
            type="button"
            class="chip"
            :class="{ active: windowDays === d }"
            @click="windowDays = d"
          >
            {{ d }} 天
          </button>
        </div>
        <button type="button" class="chip" :disabled="savingWindow" @click="onSaveWindow">
          {{ savingWindow ? '保存中…' : '保存窗口' }}
        </button>
        <p class="faint note">列表、大盘、详情检查统一按 first_seen_at 过滤。</p>
      </div>

      <!-- Runtime Info -->
      <div class="card">
        <div class="section-title">运行信息</div>
        <div class="kv">
          <span class="faint">调度实例</span>
          <span class="mono">{{ leaderInfo.instance_id || '—' }}</span>
        </div>
        <div class="kv">
          <span class="faint">当前 Leader</span>
          <span class="mono">{{ leaderInfo.leader || '—' }}</span>
        </div>
        <div class="kv">
          <span class="faint">存储模式</span>
          <span class="mono">{{ leaderInfo.mode || '—' }}</span>
        </div>
        <div class="kv">
          <span class="faint">在线 / 更新中节点</span>
          <span class="mono">{{ leaderInfo.workers ?? '—' }}</span>
        </div>
      </div>

      <!-- Proxy pool APIs -->
      </template>
      <template v-if="settingsTab === 'data'">
      <div class="card span-2">
        <div class="section-title">
          <span>代理池 API</span>
          <span class="pill mono right-pill">{{ proxyPools.length }} 个</span>
        </div>
        <p class="faint note">
          按顺序轮换多个代理 API；某个 API 返回无余量时自动尝试下一个，全部不可用会暂停爬取。
          <span v-if="proxyPaused" class="err" style="margin-left: 8px">
            当前已暂停 · 剩余约 {{ Math.ceil(proxyPauseSeconds / 60) }} 分钟
          </span>
        </p>
        <div class="backup-list">
          <div v-for="pool in proxyPools" :key="pool.id" class="backup-row">
            <input v-model="pool.name" class="mono" style="width: 140px" placeholder="名称" />
            <input
              v-model="pool.url"
              class="mono"
              style="flex: 1; min-width: 260px"
              placeholder="代理 API URL"
            />
            <label class="faint" style="display: flex; align-items: center; gap: 4px">
              <input v-model="pool.enabled" type="checkbox" /> 启用
            </label>
            <button type="button" class="chip mini-btn danger" @click="removeProxyPool(pool.id)">
              删除
            </button>
          </div>
          <div v-if="!proxyPools.length" class="faint">还没有配置代理池 API</div>
        </div>
        <div class="btn-row" style="margin-top: 10px">
          <input v-model="newPoolName" class="mono" style="width: 140px" placeholder="名称（可选）" />
          <input
            v-model="newPoolUrl"
            class="mono"
            style="flex: 1; min-width: 300px"
            placeholder="新的代理 API URL"
          />
          <button type="button" class="chip" @click="addProxyPool">添加</button>
          <button
            type="button"
            class="btn-gold"
            :disabled="savingProxyPools"
            @click="onSaveProxyPools"
          >
            {{ savingProxyPools ? '保存中…' : '保存并下发' }}
          </button>
        </div>
      </div>

      <!-- Performance Metrics -->
      </template>
      <template v-if="settingsTab === 'perf'">
      <div class="card span-2">
        <div class="section-title">
          <span>性能日志</span>
          <span class="faint mono perf-meta">
            <template v-if="perfSnap">
              uptime {{ fmtUptime(perfSnap.uptime_seconds) }} ·
              RSS {{ perfSnap.process.rss_mb ?? '—' }}MB ·
              峰值 {{ perfSnap.process.rss_peak_mb ?? '—' }}MB ·
              线程 {{ perfSnap.process.threads ?? '—' }} ·
              阈值 {{ perfSnap.slow_threshold_ms }}ms
            </template>
            <template v-else>读取中…</template>
          </span>
          <button
            type="button"
            class="chip right-pill"
            :disabled="perfLoading"
            @click="refreshPerformance"
          >
            {{ perfLoading ? '刷新中…' : '刷新' }}
          </button>
        </div>

        <div v-if="perfSnap?.memory_history?.length" class="perf-memory">
          <div class="perf-memory-head">
            <span>进程内存构成（最近 10 分钟，10 秒采样）</span>
            <span class="faint mono">
              当前 {{ memoryNowMb ?? '—' }}MB · 峰值 {{ memoryPeakMb ?? '—' }}MB
            </span>
          </div>
          <svg
            class="perf-memory-spark"
            viewBox="0 0 600 60"
            preserveAspectRatio="none"
            role="img"
            aria-label="master 进程内存构成曲线"
          >
            <path
              v-for="series in memorySeries"
              :key="series.key"
              :d="series.path"
              :fill="series.color"
              fill-opacity="0.6"
            />
          </svg>
          <div class="perf-memory-legend">
            <span v-for="series in memorySeries" :key="series.key">
              <i :style="{ background: series.color }" />
              {{ series.label }} {{ series.current.toFixed(1) }}MB
            </span>
          </div>
        </div>

        <div class="perf-toolbar">
          <input
            v-model="perfFilter"
            class="perf-search mono"
            placeholder="过滤模块名，如 db / api / valuer / crawler"
          />
          <div class="chips">
            <button
              v-for="opt in perfSortOptions"
              :key="opt.key"
              type="button"
              class="chip"
              :class="{ active: perfSort === opt.key }"
              @click="perfSort = opt.key"
            >
              {{ opt.label }}
            </button>
          </div>
          <div class="chips">
            <button
              type="button"
              class="chip"
              :class="{ active: perfTab === 'spans' }"
              @click="perfTab = 'spans'"
            >
              热点 {{ perfSnap?.spans?.length ?? 0 }}
            </button>
            <button
              type="button"
              class="chip"
              :class="{ active: perfTab === 'slow' }"
              @click="perfTab = 'slow'"
            >
              慢日志 {{ perfSnap?.recent_slow?.length ?? 0 }}
            </button>
          </div>
        </div>

        <div v-if="perfTab === 'spans'" class="perf-table-wrap">
          <table class="perf-table mono">
            <thead>
              <tr>
                <th>模块 / 调用</th>
                <th>次数</th>
                <th>错误</th>
                <th>平均</th>
                <th>p50</th>
                <th>p95</th>
                <th>p99</th>
                <th>最大</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="row in filteredSpans" :key="row.name">
                <td class="perf-name" :title="row.name">{{ row.name }}</td>
                <td>{{ row.count }}</td>
                <td :class="{ err: row.errors > 0 }">{{ row.errors }}</td>
                <td>{{ fmtMs(row.avg_ms) }}</td>
                <td>{{ fmtMs(row.p50_ms) }}</td>
                <td>{{ fmtMs(row.p95_ms) }}</td>
                <td>{{ fmtMs(row.p99_ms) }}</td>
                <td>{{ fmtMs(row.max_ms) }}</td>
              </tr>
            </tbody>
          </table>
          <div v-if="!filteredSpans.length" class="faint perf-empty">暂无匹配数据</div>
        </div>

        <div v-else class="perf-slow-list">
          <div
            v-for="(item, index) in perfSnap?.recent_slow || []"
            :key="`${item.at}-${index}`"
            class="perf-slow-row"
          >
            <span class="mono faint">{{ fmtClock(item.at) }}</span>
            <span class="perf-name" :title="item.name">{{ item.name }}</span>
            <span class="mono" :class="{ err: !item.ok }">
              {{ fmtMs(item.ms) }}ms{{ item.ok ? '' : ' · 失败' }}
            </span>
          </div>
          <div v-if="!(perfSnap?.recent_slow || []).length" class="faint perf-empty">
            暂无超过阈值的慢调用
          </div>
        </div>

        <p class="faint note">
          进程内滚动统计：每项保留最近 512 次调用；慢调用阈值
          {{ perfSnap?.slow_threshold_ms ?? 500 }}ms，最多保留最近 100 条慢日志。
        </p>
      </div>

      <!-- Elastic Autoscale & Host Fleet -->
      </template>
      <template v-if="settingsTab === 'cluster'">
      <div class="card">
        <div class="section-title">
          <span>弹性伸缩与宿主机</span>
          <span class="pill mono right-pill" :class="autoscale?.enabled ? 'green' : 'gray'">
            {{ autoscale?.enabled ? '自动扩缩已启用' : '未启用' }}
          </span>
        </div>
        <div class="kv">
          <span class="faint">宿主机在线</span>
          <span class="mono">{{ autoscale ? `${autoscale.hosts_online} / ${autoscale.hosts_total}` : '—' }}</span>
        </div>
        <div class="kv">
          <span class="faint">逻辑 Worker</span>
          <span class="mono">
            {{ autoscale ? `${autoscale.pinned_workers} 常驻 · ${autoscale.ephemeral_workers} 弹性` : '—' }}
          </span>
        </div>
        <div class="kv">
          <span class="faint">扩容阈值 / 空闲缩容</span>
          <span class="mono">
            {{
              autoscale
                ? `积压≥${autoscale.scale_up_ratio}x · 闲置${autoscale.idle_down_seconds}s`
                : '—'
            }}
          </span>
        </div>
        <div class="kv">
          <span class="faint">云端波峰溢出</span>
          <span class="mono">
            {{
              autoscale?.burst?.enabled
                ? `${autoscale.burst.provider} (${autoscale.burst.active_instances}/${autoscale.burst.max_instances})`
                : '未启用'
            }}
          </span>
        </div>
        <div v-if="hosts.length" class="update-nodes">
          <div v-for="h in hosts" :key="h.host_id" class="update-node">
            <span class="name">{{ h.name || h.host_id }}</span>
            <span class="ver mono">
              {{ h.active_workers }}/{{ h.max_workers }}
              <button
                type="button"
                class="chip mini-btn"
                style="margin-left: 6px"
                :disabled="
                  h.status !== 'online' ||
                  h.active_workers >= h.max_workers ||
                  scalingHost === h.host_id
                "
                @click="onQuickSpawnHost(h)"
              >
                + 扩容
              </button>
            </span>
          </div>
        </div>
        <p v-else class="faint note">
          宿主机上线后将在此显示槽位与快捷扩容入口（重启各机器服务即可切入默认 <code>glass host</code> 模式）。
        </p>
      </div>

      <!-- Scheduled Patrol Status Card -->
      <div class="card span-2">
        <div class="section-title">
          <span>定时巡检与异常短路</span>
          <span
            class="pill mono right-pill"
            :class="
              patrol?.last_report?.status === 'critical'
                ? 'red'
                : patrol?.last_report?.status === 'warning'
                  ? 'orange'
                  : 'green'
            "
          >
            {{
              !patrol?.last_report
                ? '待首次巡检'
                : patrol.last_report.status === 'critical'
                  ? `严重告警 (${patrol.last_report.issues?.length ?? 0})`
                  : patrol.last_report.status === 'warning'
                    ? `告警 (${patrol.last_report.issues?.length ?? 0})`
                    : '集群健康'
            }}
          </span>
        </div>

        <div class="kv">
          <span class="faint">定时计划</span>
          <span class="mono">
            {{ patrol?.enabled ? `每 ${patrol.interval_seconds}s` : '已停用' }}
            <template v-if="patrol?.last_report?.checked_at">
              · 最近
              {{ fmtUtcCst(patrol.last_report.checked_at, { year: true, seconds: false }) }}
            </template>
          </span>
        </div>

        <div v-if="patrol?.last_report?.issues?.length" class="patrol-box">
          <div v-for="iss in patrol.last_report.issues" :key="iss.code" class="patrol-line mono">
            <span class="pill" :class="iss.severity === 'critical' ? 'red' : 'orange'">
              {{ iss.severity }}
            </span>
            <span>{{ iss.message }}</span>
          </div>
        </div>
        <div v-if="patrol?.last_report?.actions?.length" class="patrol-box">
          <div
            v-for="(act, idx) in patrol.last_report.actions"
            :key="idx"
            class="patrol-line mono"
          >
            <span class="pill blue">短路</span>
            <span>{{ act.detail }}</span>
          </div>
        </div>

        <div class="btn-row" style="margin-top: 12px">
          <button
            type="button"
            class="btn-gold"
            :disabled="runningPatrol"
            @click="onRunPatrol"
          >
            {{ runningPatrol ? '巡检中…' : '立即巡检' }}
          </button>
        </div>
      </div>

      <!-- Live Runtime Configuration Center -->
      </template>
      <template v-if="settingsTab === 'runtime'">
      <div v-if="liveCfg && liveCfg.autoscale && liveCfg.elastic && liveCfg.crawl && liveCfg.burst" class="card span-2">
        <div class="section-title">
          <span>实时运行配置中心</span>
          <div class="chips right-pill">
            <button
              type="button"
              class="chip mini-btn"
              :class="{ active: liveTab === 'autoscale' }"
              @click="liveTab = 'autoscale'"
            >
              弹性伸缩
            </button>
            <button
              type="button"
              class="chip mini-btn"
              :class="{ active: liveTab === 'elastic' }"
              @click="liveTab = 'elastic'"
            >
              单机护栏与休眠
            </button>
            <button
              type="button"
              class="chip mini-btn"
              :class="{ active: liveTab === 'crawl' }"
              @click="liveTab = 'crawl'"
            >
              采集与风控
            </button>
            <button
              type="button"
              class="chip mini-btn"
              :class="{ active: liveTab === 'burst' }"
              @click="liveTab = 'burst'"
            >
              云端波峰溢出
            </button>
          </div>
        </div>

        <div v-if="liveTab === 'autoscale'" class="cfg-grid">
          <label class="cfg-check">
            <input v-model="liveCfg.autoscale.enabled" type="checkbox" />
            <span>启用自动扩缩容</span>
          </label>
          <div class="cfg-item">
            <span>扩容积压倍率 (待抓/总并发)</span>
            <input v-model.number="liveCfg.autoscale.scale_up_ratio" type="number" step="0.5" min="0.5" max="100" class="mono" />
          </div>
          <div class="cfg-item">
            <span>扩容冷却期 (秒)</span>
            <input v-model.number="liveCfg.autoscale.scale_up_cooldown" type="number" min="10" max="3600" class="mono" />
          </div>
          <div class="cfg-item">
            <span>弹性节点闲置缩容 (秒)</span>
            <input v-model.number="liveCfg.autoscale.idle_down_seconds" type="number" min="30" max="7200" class="mono" />
          </div>
          <div class="cfg-item">
            <span>宿主机最低可用内存 (MB)</span>
            <input v-model.number="liveCfg.autoscale.min_host_avail_mb" type="number" min="200" max="65536" class="mono" />
          </div>
          <div class="cfg-item">
            <span>Master 默认节点下限 / 上限</span>
            <div class="cfg-pair">
              <input v-model.number="liveCfg.autoscale.min_workers" type="number" min="0" max="16" class="mono" />
              <span class="faint">/</span>
              <input v-model.number="liveCfg.autoscale.max_workers" type="number" min="1" max="16" class="mono" />
            </div>
          </div>
        </div>

        <div v-else-if="liveTab === 'elastic'" class="cfg-grid">
          <div class="cfg-item">
            <span>浏览器空闲休眠 (秒, 0=禁用)</span>
            <input v-model.number="liveCfg.elastic.browser_idle_sleep_seconds" type="number" min="0" max="3600" class="mono" />
          </div>
          <div class="cfg-item">
            <span>低电量休眠阈值 (%, 未充电)</span>
            <input v-model.number="liveCfg.elastic.low_battery_sleep_pct" type="number" min="0" max="95" class="mono" />
          </div>
          <div class="cfg-item">
            <span>节点并发下限 / 上限 (动态伸缩)</span>
            <div class="cfg-pair">
              <input v-model.number="liveCfg.elastic.capacity_min" type="number" min="1" max="32" class="mono" />
              <span class="faint">/</span>
              <input v-model.number="liveCfg.elastic.capacity_max" type="number" min="1" max="32" class="mono" />
            </div>
          </div>
          <div class="cfg-item">
            <span>单并发槽位所需内存 (MB)</span>
            <input v-model.number="liveCfg.elastic.mem_per_slot_mb" type="number" min="16" max="8192" class="mono" />
          </div>
          <div class="cfg-item">
            <span>宿主机系统保留内存 (MB)</span>
            <input v-model.number="liveCfg.elastic.mem_reserve_mb" type="number" min="128" max="32768" class="mono" />
          </div>
          <div class="cfg-item">
            <span>高 CPU 降载阈值 (%)</span>
            <input v-model.number="liveCfg.elastic.cpu_high_pct" type="number" min="20" max="99" class="mono" />
          </div>
        </div>

        <div v-else-if="liveTab === 'crawl'" class="cfg-grid">
          <div class="cfg-item">
            <span>列表最大翻页数</span>
            <input v-model.number="liveCfg.crawl.max_pages" type="number" min="1" max="200" class="mono" />
          </div>
          <div class="cfg-item">
            <span>详情抓取间隔 (秒)</span>
            <input v-model.number="liveCfg.crawl.detail_interval_seconds" type="number" step="0.5" min="0" max="60" class="mono" />
          </div>
          <label class="cfg-check">
            <input v-model="liveCfg.crawl.rate_limit_enabled" type="checkbox" />
            <span>启用令牌桶限速</span>
          </label>
          <div class="cfg-item">
            <span>限速 RPS / Burst</span>
            <div class="cfg-pair">
              <input v-model.number="liveCfg.crawl.rate_limit_rps" type="number" step="0.1" min="0.05" max="50" class="mono" />
              <span class="faint">/</span>
              <input v-model.number="liveCfg.crawl.rate_limit_burst" type="number" min="1" max="100" class="mono" />
            </div>
          </div>
          <div class="cfg-item">
            <span>请求抖动比例 (0-1)</span>
            <input v-model.number="liveCfg.crawl.rate_limit_jitter" type="number" step="0.05" min="0" max="1" class="mono" />
          </div>
          <div class="cfg-item">
            <span>封禁基础/最大冷却 (秒)</span>
            <div class="cfg-pair">
              <input v-model.number="liveCfg.crawl.block_cooldown_base" type="number" min="10" max="7200" class="mono" />
              <span class="faint">/</span>
              <input v-model.number="liveCfg.crawl.block_cooldown_max" type="number" min="30" max="86400" class="mono" />
            </div>
          </div>
          <label class="cfg-check">
            <input v-model="liveCfg.crawl.fallback_worker" type="checkbox" />
            <span>启用 Leader 兜底节点</span>
          </label>
          <label class="cfg-check">
            <input v-model="liveCfg.crawl.fallback_always" type="checkbox" />
            <span>兜底节点常驻待命</span>
          </label>
          <div class="cfg-item">
            <span>兜底节点并发数 (0=动态)</span>
            <input v-model.number="liveCfg.crawl.fallback_capacity" type="number" min="0" max="8" class="mono" />
          </div>
        </div>

        <div v-else-if="liveTab === 'burst'" class="cfg-grid">
          <label class="cfg-check">
            <input v-model="liveCfg.burst.enabled" type="checkbox" />
            <span>启用云端按需波峰扩容</span>
          </label>
          <div class="cfg-item">
            <span>Provider</span>
            <select v-model="liveCfg.burst.provider" class="chip">
              <option value="webhook">webhook</option>
              <option value="fly">fly (Fly.io Machines)</option>
            </select>
          </div>
          <div class="cfg-item">
            <span>最大云端实例数 / 单实例并发</span>
            <div class="cfg-pair">
              <input v-model.number="liveCfg.burst.max_instances" type="number" min="1" max="50" class="mono" />
              <span class="faint">/</span>
              <input v-model.number="liveCfg.burst.worker_capacity" type="number" min="1" max="8" class="mono" />
            </div>
          </div>
          <div class="cfg-item">
            <span>云端扩容冷却期 (秒)</span>
            <input v-model.number="liveCfg.burst.cooldown_seconds" type="number" min="10" max="3600" class="mono" />
          </div>
          <div class="cfg-item">
            <span>API Token ({{ liveCfg.burst.api_token_configured ? '已配置，留空保持' : '未配置' }})</span>
            <input v-model="liveCfg.burst.api_token" type="password" placeholder="输入新 Token 覆盖" autocomplete="off" />
          </div>
          <template v-if="liveCfg.burst.provider === 'webhook'">
            <div class="cfg-item">
              <span>Webhook Spawn URL</span>
              <input v-model="liveCfg.burst.spawn_url" type="text" placeholder="https://.../spawn" class="mono" />
            </div>
            <div class="cfg-item">
              <span>Webhook Destroy URL</span>
              <input v-model="liveCfg.burst.destroy_url" type="text" placeholder="https://.../destroy" class="mono" />
            </div>
          </template>
          <template v-else>
            <div class="cfg-item">
              <span>Fly App / Region</span>
              <div class="cfg-pair">
                <input v-model="liveCfg.burst.fly_app" type="text" placeholder="app-name" class="mono" />
                <input v-model="liveCfg.burst.fly_region" type="text" placeholder="hkg" class="mono" style="width: 72px" />
              </div>
            </div>
            <div class="cfg-item">
              <span>Fly 镜像</span>
              <input v-model="liveCfg.burst.fly_image" type="text" placeholder="ghcr.io/...:latest" class="mono" />
            </div>
            <div class="cfg-item">
              <span>Fly 内存(MB) / CPU 核</span>
              <div class="cfg-pair">
                <input v-model.number="liveCfg.burst.fly_memory_mb" type="number" min="512" max="16384" class="mono" />
                <span class="faint">/</span>
                <input v-model.number="liveCfg.burst.fly_cpus" type="number" min="1" max="8" class="mono" />
              </div>
            </div>
          </template>
        </div>

        <div class="btn-row" style="margin-top: 14px">
          <button
            type="button"
            class="btn-gold"
            :disabled="savingLive"
            @click="onSaveLiveConfig"
          >
            {{ savingLive ? '保存并下发中…' : '保存并实时下发全网' }}
          </button>
          <button type="button" class="chip" :disabled="savingLive" @click="onReloadLiveConfig">
            重置为当前生效值
          </button>
        </div>
        <p class="faint note">
          保存后立即写入 rqlite 持久化（重启不丢失）并实时广播至所有在线执行节点，无需重启服务。
        </p>
      </div>
      <div v-else class="card span-2 empty-state">
        暂无实时运行配置数据，请确认调度节点已就绪。
        <div style="margin-top: 12px">
          <button type="button" class="chip" @click="onReloadLiveConfig">重新读取</button>
        </div>
      </div>

      <!-- Backups & Export -->
      </template>
      <template v-if="settingsTab === 'data'">
      <div class="card span-2">
        <div class="section-title">
          <span>数据备份与导出</span>
          <button
            type="button"
            class="btn-gold right-pill"
            :disabled="creatingBackup"
            @click="onCreateBackup"
          >
            {{ creatingBackup ? '备份中…' : '立即备份' }}
          </button>
        </div>
        <p class="faint note">自动备份每 24 小时一次，保留最近 5 份。</p>
        <div v-if="creatingBackup" class="faint mono" style="margin: 8px 0">
          <progress
            :value="backupJob?.percent ?? 0"
            max="100"
            style="width: 180px; height: 10px; vertical-align: middle; margin-right: 8px"
          />
          {{ backupStageText }}
        </div>

        <div class="backup-list">
          <div v-if="!backups.length" class="faint">还没有备份</div>
          <div v-for="item in backups" :key="item.name" class="backup-row">
            <span class="backup-name mono">{{ item.name }}</span>
            <span class="faint mono">
              {{ fmtSize(item.size) }} · {{ fmtUtcCst(item.created_at, { year: true }) }}
            </span>
            <div class="btn-row">
              <button
                type="button"
                class="chip mini-btn"
                @click="onDownloadBackup(item.name)"
              >
                下载
              </button>
              <button
                type="button"
                class="chip mini-btn danger"
                @click="onDeleteBackup(item.name)"
              >
                {{ confirmDeleteBackup === item.name ? '确认删除?' : '删除' }}
              </button>
            </div>
          </div>
        </div>

        <div class="export-block">
          <div class="section-title">导出账号</div>
          <div class="btn-row">
            <select v-model="exportFormat" class="chip">
              <option value="csv">CSV</option>
              <option value="json">JSON</option>
            </select>
            <select v-model="exportScope" class="chip">
              <option value="active">全部在售</option>
              <option value="all">全部（含已售）</option>
            </select>
            <button type="button" class="btn-gold" :disabled="exporting" @click="onExport">
              {{ exporting ? '导出中…' : '导出文件' }}
            </button>
          </div>
          <p class="faint note">CSV 带 UTF-8 BOM，Excel 直接打开；JSON 含完整详情字段。</p>
        </div>
      </div>
      </template>
    </div>

    <DeviceManagerModal :open="deviceModalOpen" @close="deviceModalOpen = false" />
  </section>
</template>

<style scoped>
.settings-nav {
  margin-bottom: 16px;
}
.settings-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 14px;
}
.span-2 {
  grid-column: span 2;
}
@media (max-width: 860px) {
  .settings-grid {
    grid-template-columns: 1fr;
  }
  .span-2 {
    grid-column: span 1;
  }
}
.status-row {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13px;
}
.dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--faint);
}
.dot.ok {
  background: var(--green);
  box-shadow: 0 0 8px var(--green);
}
.mini-btn {
  height: 26px;
  padding: 0 9px;
  font-size: 12px;
}
.note {
  font-size: 12px;
  margin: 10px 0 0;
}
.right-pill {
  margin-left: auto;
}
.rel-ver {
  margin: 0 0 10px;
  font-size: 12.5px;
}
.update-nodes {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin-bottom: 12px;
}
.update-node {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 10px;
  font-size: 12.5px;
}
.update-node .ver {
  color: var(--faint);
}
.update-node.outdated .ver {
  color: var(--gold);
}
.update-node.updating .ver {
  color: var(--accent);
}
.update-node.offline {
  opacity: 0.45;
}
.win-field {
  margin-bottom: 10px;
}
.win-field input {
  width: 76px;
}
.preset-chips {
  margin-bottom: 12px;
}
.kv {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 8px 0;
  border-bottom: 1px solid var(--line);
  font-size: 13px;
}
.kv:last-child {
  border-bottom: none;
}
.backup-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin-top: 12px;
}
.backup-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  background: var(--surface-2);
  border: 1px solid var(--line);
  font-size: 12.5px;
}
.cfg-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(260px, 1fr));
  gap: 12px;
  margin-top: 12px;
}
.cfg-item,
.cfg-check {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 9px 12px;
  border-radius: var(--radius-sm);
  background: var(--surface-2);
  border: 1px solid var(--line);
  font-size: 12.5px;
}
.cfg-check {
  justify-content: flex-start;
  cursor: pointer;
}
.cfg-item input[type='number'],
.cfg-item input[type='text'],
.cfg-item input[type='password'] {
  width: 110px;
  text-align: right;
}
.cfg-item input[type='text'],
.cfg-item input[type='password'] {
  width: 170px;
  text-align: left;
}
.cfg-pair {
  display: flex;
  align-items: center;
  gap: 6px;
}
.cfg-pair input {
  width: 72px !important;
}
.patrol-box {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin-top: 10px;
}
.patrol-line {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 12.5px;
}
.backup-name {
  font-weight: 600;
}
.export-block {
  margin-top: 20px;
  padding-top: 16px;
  border-top: 1px solid var(--line);
}
.perf-meta {
  margin-left: 8px;
  font-size: 11.5px;
}
.perf-toolbar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 10px;
  margin-bottom: 10px;
}
.perf-search {
  flex: 1;
  min-width: 220px;
  padding: 7px 10px;
  border: 1px solid var(--line);
  border-radius: 7px;
  background: var(--surface);
  color: var(--text);
  font-size: 12px;
}
.perf-table-wrap {
  max-height: 420px;
  overflow: auto;
  border: 1px solid var(--line);
  border-radius: 8px;
}
.perf-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 11.5px;
}
.perf-table th,
.perf-table td {
  padding: 6px 9px;
  text-align: right;
  white-space: nowrap;
  border-bottom: 1px solid var(--line);
}
.perf-table th:first-child,
.perf-table td:first-child {
  text-align: left;
}
.perf-table thead th {
  position: sticky;
  top: 0;
  z-index: 1;
  background: var(--surface-solid);
  color: var(--faint);
  font-weight: 500;
}
.perf-name {
  max-width: 460px;
  overflow: hidden;
  text-overflow: ellipsis;
}
.perf-table td.err,
.perf-slow-row .err {
  color: var(--red);
}
.perf-slow-list {
  display: flex;
  flex-direction: column;
  max-height: 360px;
  overflow: auto;
  border: 1px solid var(--line);
  border-radius: 8px;
}
.perf-slow-row {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 7px 10px;
  font-size: 11.5px;
  border-bottom: 1px solid var(--line);
}
.perf-slow-row:last-child {
  border-bottom: none;
}
.perf-slow-row .perf-name {
  flex: 1;
}
.perf-empty {
  padding: 16px;
  text-align: center;
  font-size: 12px;
}
.perf-memory {
  margin-bottom: 12px;
  padding: 10px 12px;
  border: 1px solid var(--line);
  border-radius: 8px;
  background: var(--surface-solid);
}
.perf-memory-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 6px;
  font-size: 11.5px;
}
.perf-memory-spark {
  display: block;
  width: 100%;
  height: 60px;
}
.perf-memory-legend {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 12px;
  margin-top: 6px;
  font-size: 11px;
  color: var(--faint);
}
.perf-memory-legend span {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
.perf-memory-legend i {
  width: 8px;
  height: 8px;
  border-radius: 2px;
  flex: none;
}
</style>
