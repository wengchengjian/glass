<script setup lang="ts">
import { computed, shallowRef } from 'vue'
import IosSegmented, { type SegmentedOption } from '@/components/common/IosSegmented.vue'
import OverviewBentoGrid from '@/components/overview/OverviewBentoGrid.vue'
import NodesPanel from '@/components/overview/NodesPanel.vue'
import SiteLoadPanel from '@/components/overview/SiteLoadPanel.vue'
import CrawlValvesPanel from '@/components/overview/CrawlValvesPanel.vue'
import RecentTasksPanel from '@/components/overview/RecentTasksPanel.vue'
import ProxyPoolPanel from '@/components/overview/ProxyPoolPanel.vue'
import SourceCatalog from '@/components/overview/SourceCatalog.vue'
import { clusterApi } from '@/api'
import { usePolling } from '@/composables/usePolling'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import type {
  CrawlSource,
  HostNode,
  OverviewResponse,
  SchedulerMetricsResponse,
  SchedulerWindow,
  WorkerNode,
} from '@/types/api'

const app = useAppStore()
const mappings = useMappingsStore()

const ov = shallowRef<OverviewResponse | null>(null)
const hosts = shallowRef<HostNode[]>([])
const sources = shallowRef<CrawlSource[]>([])
const schedulerWindow = shallowRef<SchedulerWindow>('1h')
const selectedSource = shallowRef('')
const schedulerMetrics = shallowRef<SchedulerMetricsResponse | null>(null)
const metricsLoading = shallowRef(false)
const errMsg = shallowRef('')
const catalogOpen = shallowRef(false)
const opsTab = shallowRef<'nodes' | 'sites' | 'valves' | 'tasks' | 'proxy'>('nodes')
let overviewSeq = 0

const hasProxy = computed(() => {
  const p = ov.value?.proxy
  return Boolean(p?.configured || p?.enabled || p?.leases?.length)
})

// Authoritatively reconcile worker online status against parent host connectivity & heartbeat freshness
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

const opsTabOptions = computed<SegmentedOption<'nodes' | 'sites' | 'valves' | 'tasks' | 'proxy'>[]>(() => {
  const opts: SegmentedOption<'nodes' | 'sites' | 'valves' | 'tasks' | 'proxy'>[] = [
    { value: 'nodes', label: '节点集群', badge: onlineHostBadge.value },
    { value: 'sites', label: '站点负载' },
    { value: 'valves', label: '采集阀门' },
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
  const activeWindow = schedulerWindow.value
  try {
    const [overview, hostList, sched] = await Promise.all([
      clusterApi.overview(),
      clusterApi.hosts().catch(() => [] as HostNode[]),
      clusterApi.schedulerMetrics(activeWindow).catch(() => null),
    ])
    if (seq !== overviewSeq) return
    ov.value = overview
    hosts.value = hostList
    sources.value = overview.crawl_sources || []
    if (sched && schedulerWindow.value === activeWindow) {
      schedulerMetrics.value = sched
    }
    app.clusterOnline = true
    errMsg.value = ''
  } catch (e) {
    if (seq !== overviewSeq) return
    app.clusterOnline = false
    errMsg.value = e instanceof Error ? e.message : '加载总览失败'
  }
}

async function onWindowChange(next: SchedulerWindow): Promise<void> {
  if (schedulerWindow.value === next) return
  schedulerWindow.value = next
  metricsLoading.value = true
  try {
    const res = await clusterApi.schedulerMetrics(next)
    if (schedulerWindow.value === next) {
      schedulerMetrics.value = res
    }
  } catch {
    /* keep existing data */
  } finally {
    if (schedulerWindow.value === next) {
      metricsLoading.value = false
    }
  }
}

usePolling(loadOverview, { intervalMs: 10_000, immediate: true })
</script>

<template>
  <section class="page">
    <div v-if="errMsg && !ov" class="empty-state">{{ errMsg }}</div>

    <template v-else>
      <OverviewBentoGrid
        :ov="ov"
        :metrics="schedulerMetrics"
        :loading="metricsLoading"
        :window="schedulerWindow"
        :selected-source="selectedSource"
        :nodes="effectiveNodes"
        :hosts="hosts"
        :sources="sources"
        :detail-progress="ov?.detail_progress || []"
        @update:window="onWindowChange"
        @update:selected-source="selectedSource = $event"
        @open-catalog="catalogOpen = true"
        @refresh="loadOverview"
      />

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
          <SiteLoadPanel
            v-else-if="opsTab === 'sites'"
            :metrics="schedulerMetrics"
            :tasks="ov?.tasks"
            :sources="sources"
            :is-leader="ov?.leader?.is_leader !== false"
            @refresh="loadOverview"
          />
          <CrawlValvesPanel
            v-else-if="opsTab === 'valves'"
            :targets="ov?.crawl_targets || []"
            :sources="sources"
            :detail-progress="ov?.detail_progress || []"
            :selected-source="selectedSource"
            @refresh="loadOverview"
          />
          <RecentTasksPanel
            v-else-if="opsTab === 'tasks'"
            :tasks="ov?.tasks?.items || []"
            :selected-source="selectedSource"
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

    <SourceCatalog
      v-if="ov"
      :open="catalogOpen"
      :sources="sources"
      :targets="ov.crawl_targets || []"
      :is-leader="ov?.leader?.leader === 'self'"
      @refresh="loadOverview"
      @close="catalogOpen = false"
    />
  </section>
</template>

<style scoped>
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
