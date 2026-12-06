<script setup lang="ts">
import { computed, shallowRef } from 'vue'
import IosSegmented, { type SegmentedOption } from '@/components/common/IosSegmented.vue'
import NodesPanel from '@/components/overview/NodesPanel.vue'
import RecentTasksPanel from '@/components/overview/RecentTasksPanel.vue'
import ProxyPoolPanel from '@/components/overview/ProxyPoolPanel.vue'
import AdaptiveModal from '@/components/overview/AdaptiveModal.vue'
import { clusterApi } from '@/api'
import { usePolling } from '@/composables/usePolling'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import type {
  CrawlSource,
  HostNode,
  OverviewResponse,
  SchedulerMetricsResponse,
  WorkerNode,
} from '@/types/api'

const app = useAppStore()
const mappings = useMappingsStore()

const ov = shallowRef<OverviewResponse | null>(null)
const hosts = shallowRef<HostNode[]>([])
const sources = shallowRef<CrawlSource[]>([])
const schedulerMetrics = shallowRef<SchedulerMetricsResponse | null>(null)
const errMsg = shallowRef('')
const opsTab = shallowRef<'nodes' | 'tasks' | 'proxy'>('nodes')
const adaptiveOpen = shallowRef(false)
let overviewSeq = 0

const effectiveNodes = computed<WorkerNode[]>(() => {
  const hostOnlineMap = new Map<string, boolean>()
  for (const h of hosts.value || []) {
    hostOnlineMap.set(h.host_id, h.status === 'online')
  }
  const nowMs = Date.now()
  return (ov.value?.nodes || []).map((n) => {
    if (n.host_id && hostOnlineMap.get(n.host_id) === false) {
      return { ...n, status: 'offline' as const, active_tasks: 0 }
    }
    if (n.status !== 'offline' && n.last_heartbeat) {
      const raw = n.last_heartbeat.trim()
      const iso = /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/.test(raw)
        ? raw.replace(' ', 'T') + 'Z'
        : raw
      const ts = Date.parse(iso)
      if (Number.isFinite(ts) && nowMs - ts > 10 * 60_000) {
        return { ...n, status: 'offline' as const, active_tasks: 0 }
      }
    }
    return n
  })
})

const onlineHostBadge = computed(() => {
  if (hosts.value.length) {
    const on = hosts.value.filter((h) => h.status === 'online').length
    return `${on}/${hosts.value.length}`
  }
  return effectiveNodes.value.filter((n) => n.status !== 'offline').length + 1
})

const summary = computed(() => {
  const tasks = ov.value?.tasks
  return {
    total: ov.value?.stats?.total ?? 0,
    sources: sources.value.length,
    pending: tasks?.summary?.pending ?? 0,
    leased: tasks?.summary?.leased ?? 0,
    dead: tasks?.summary?.dead ?? 0,
  }
})

const hasProxy = computed(() => {
  const p = ov.value?.proxy
  return Boolean(p?.configured || p?.enabled || p?.leases?.length)
})

const opsTabOptions = computed<SegmentedOption<'nodes' | 'tasks' | 'proxy'>[]>(() => {
  const opts: SegmentedOption<'nodes' | 'tasks' | 'proxy'>[] = [
    { value: 'nodes', label: '节点集群', badge: onlineHostBadge.value },
    { value: 'tasks', label: '最近任务', badge: ov.value?.tasks?.items?.length || undefined },
  ]
  if (hasProxy.value) {
    opts.push({
      value: 'proxy',
      label: '出口代理',
      badge: ov.value?.proxy?.active_leases ?? ov.value?.proxy?.leases?.length ?? undefined,
    })
  }
  return opts
})

async function loadOverview(): Promise<void> {
  const seq = ++overviewSeq
  await mappings.ensureLoaded()
  try {
    const [overview, hostList, sched] = await Promise.all([
      clusterApi.overview(),
      clusterApi.hosts().catch(() => [] as HostNode[]),
      clusterApi.schedulerMetrics('1h').catch(() => null),
    ])
    if (seq !== overviewSeq) return
    ov.value = overview
    hosts.value = hostList
    sources.value = overview.crawl_sources || []
    if (sched) schedulerMetrics.value = sched
    app.clusterOnline = true
    errMsg.value = ''
  } catch (e) {
    if (seq !== overviewSeq) return
    app.clusterOnline = false
    errMsg.value = e instanceof Error ? e.message : '加载总览失败'
  }
}

usePolling(loadOverview, { intervalMs: 10_000, immediate: true })
</script>

<template>
  <section class="page">
    <div v-if="errMsg && !ov" class="empty-state">{{ errMsg }}</div>

    <template v-else>
      <header class="overview-head">
        <div>
          <h1>集群总览</h1>
          <p class="faint">分布式采集控制面 · 只读示例数据源</p>
        </div>
        <button type="button" class="btn" @click="adaptiveOpen = true">自适应调速</button>
      </header>

      <div class="stat-grid">
        <article class="card stat-card">
          <span class="faint">收录条目</span>
          <b class="tnum">{{ summary.total.toLocaleString('zh-CN') }}</b>
        </article>
        <article class="card stat-card">
          <span class="faint">数据源</span>
          <b class="tnum">{{ summary.sources }}</b>
        </article>
        <article class="card stat-card">
          <span class="faint">待领任务</span>
          <b class="tnum">{{ summary.pending }}</b>
        </article>
        <article class="card stat-card">
          <span class="faint">执行中</span>
          <b class="tnum">{{ summary.leased }}</b>
        </article>
        <article class="card stat-card">
          <span class="faint">死信</span>
          <b class="tnum" :class="{ 'text-red': summary.dead > 0 }">{{ summary.dead }}</b>
        </article>
        <article class="card stat-card">
          <span class="faint">在线节点</span>
          <b class="tnum">{{ onlineHostBadge }}</b>
        </article>
      </div>

      <section class="card ops-card">
        <div class="ops-header">
          <IosSegmented v-model="opsTab" :options="opsTabOptions" aria-label="集群运维视图" />
        </div>

        <div class="ops-body">
          <NodesPanel
            v-if="opsTab === 'nodes'"
            :nodes="effectiveNodes"
            :hosts="hosts"
            :leader="ov?.leader || {}"
            :storage="ov?.storage || {}"
            :tasks="ov?.tasks"
            @refresh="loadOverview"
          />
          <RecentTasksPanel
            v-else-if="opsTab === 'tasks'"
            :tasks="ov?.tasks?.items || []"
            selected-source=""
          />
          <ProxyPoolPanel
            v-else-if="opsTab === 'proxy' && hasProxy"
            :proxy="ov?.proxy"
            :is-leader="ov?.leader?.is_leader !== false"
            @refresh="loadOverview"
          />
        </div>
      </section>
    </template>

    <AdaptiveModal
      :open="adaptiveOpen"
      :is-leader="ov?.leader?.is_leader !== false"
      @close="adaptiveOpen = false"
      @saved="loadOverview"
    />
  </section>
</template>

<style scoped>
.overview-head {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 16px;
  flex-wrap: wrap;
  margin-bottom: 18px;
}
.overview-head h1 {
  margin: 0 0 4px;
  font-size: 24px;
}
.stat-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
  gap: 12px;
  margin-bottom: 18px;
}
.stat-card {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 16px;
}
.stat-card b {
  font-size: 24px;
}
.ops-card {
  display: flex;
  flex-direction: column;
  gap: 18px;
}
.ops-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.ops-body {
  min-height: 120px;
}
</style>
