<script setup lang="ts">
import { computed, ref, shallowRef } from 'vue'
import StatusPill from '@/components/common/StatusPill.vue'
import { clusterApi } from '@/api'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import { parseWorkerCapabilities } from '@/utils/format'
import type { HostNode, OverviewResponse, WorkerNode } from '@/types/api'

const props = defineProps<{
  nodes: WorkerNode[]
  hosts: HostNode[]
  leader: OverviewResponse['leader']
  storage: OverviewResponse['storage']
  tasks?: OverviewResponse['tasks']
}>()

const emit = defineEmits<{
  refresh: []
}>()

const app = useAppStore()
const mappings = useMappingsStore()

const busyNode = shallowRef<string | null>(null)
const confirmDrainId = shallowRef<string | null>(null)
const confirmDeleteId = shallowRef<string | null>(null)

// Collapsible host dropdown cards — collapsed by default!
const expandedKeys = ref<Record<string, boolean>>({})

function isExpanded(key: string): boolean {
  return Boolean(expandedKeys.value[key])
}

function toggleExpand(key: string): void {
  expandedKeys.value = {
    ...expandedKeys.value,
    [key]: !expandedKeys.value[key],
  }
}

function formatVersion(ver?: string | null): string {
  const s = (ver || '').trim()
  if (!s) return ''
  return s.startsWith('v') || s.startsWith('V') ? s : `v${s}`
}

const quorumInfo = computed(() => {
  const voters = (props.storage?.nodes || []).filter((n) => n.suffrage === 'voter')
  const onlineVoters =
    props.nodes.filter(
      (n) =>
        (n.status === 'online' || n.status === 'sleeping' || n.status === 'updating') &&
        n.rqlite_suffrage === 'voter',
    ).length + 1
  const quorum = Math.floor(voters.length / 2) + 1
  return {
    text: `rqlite ${onlineVoters}/${voters.length} 投票在线 · Quorum ${quorum} · Leader ${props.storage?.leader || '—'}`,
    healthy: onlineVoters >= quorum,
  }
})

const workerShards = computed(() => {
  const shards = props.tasks?.shards || {}
  const map = new Map<string, string[]>()
  for (const [source, workerIds] of Object.entries(shards)) {
    for (const wid of workerIds || []) {
      const list = map.get(wid) || []
      list.push(source)
      map.set(wid, list)
    }
  }
  for (const list of map.values()) list.sort()
  return map
})

interface WorkerRow {
  node: WorkerNode
  hasNative: boolean
  roleSwitch: boolean
  shards: string[]
  slotPct: number
}

interface HostGroup {
  key: string
  host: HostNode | null
  title: string
  subtitle: string
  version: string
  isLeader: boolean
  status: WorkerNode['status']
  onlineWorkers: number
  totalWorkers: number
  cpu: number | null
  memPct: number | null
  memAvailMb: number | null
  diskPercent: number | null
  batteryLevel: number | null
  batteryCharging: boolean | null
  workers: WorkerRow[]
}

function normalizeWorkerForHost(w: WorkerNode, hostOffline: boolean): WorkerNode {
  if (hostOffline) {
    return { ...w, status: 'offline', active_tasks: 0 }
  }
  return w
}

function summarizeStatus(workers: WorkerNode[], hostOnline: boolean): WorkerNode['status'] {
  // Authoritative: if the host itself is disconnected/offline, NEVER display it as online!
  if (!hostOnline) return 'offline'
  if (workers.some((w) => w.status === 'updating')) return 'updating'
  if (workers.some((w) => w.status === 'online')) return 'online'
  if (workers.some((w) => w.status === 'sleeping')) return 'sleeping'
  if (workers.some((w) => w.status === 'draining')) return 'draining'
  return 'online'
}

function sortWorkers(list: WorkerNode[]): WorkerNode[] {
  const rank = (st: WorkerNode['status']) =>
    st === 'online' ? 0 : st === 'updating' ? 1 : st === 'draining' ? 2 : st === 'sleeping' ? 3 : 4
  return [...list].sort((a, b) => rank(a.status) - rank(b.status) || a.worker_id.localeCompare(b.worker_id))
}

function toWorkerRow(n: WorkerNode): WorkerRow {
  const caps = parseWorkerCapabilities(n.capabilities)
  const cap = Math.max(0, Number(n.capacity || 0))
  const act = n.status === 'offline' ? 0 : Math.max(0, Number(n.active_tasks || 0))
  return {
    node: n,
    hasNative: Boolean(caps.has_native),
    roleSwitch: Boolean(caps.role_switch),
    shards: n.status === 'offline' ? [] : workerShards.value.get(n.worker_id) || [],
    slotPct: cap > 0 ? Math.min(100, Math.round((act / cap) * 100)) : 0,
  }
}

function calcMemPct(used?: number | null, total?: number | null): number | null {
  if (used == null || !total) return null
  return Math.max(0, Math.min(100, Math.round((used / total) * 100)))
}

const groups = computed<HostGroup[]>(() => {
  const out: HostGroup[] = []
  const nodeById = new Map<string, WorkerNode>()
  for (const n of props.nodes || []) {
    if (n?.worker_id) nodeById.set(n.worker_id, n)
  }

  const leaderHost = props.leader?.host || ''
  const leaderMachine = props.leader?.machine_id || ''
  const leaderHostObj =
    (props.hosts || []).find(
      (h) =>
        (leaderHost && h.host_id === leaderHost) ||
        (leaderMachine && h.machine_id === leaderMachine),
    ) || null
  const leaderHostIds = new Set(
    [leaderHost, leaderHostObj?.host_id].filter((id): id is string => Boolean(id)),
  )

  const assigned = new Set<string>()

  // 1. Leader / Cloud Host
  const leaderOnline = leaderHostObj ? leaderHostObj.status === 'online' : true
  const leaderWorkersMap = new Map<string, WorkerNode>()
  for (const w of leaderHostObj?.workers || []) {
    const live = nodeById.get(w.worker_id)
    leaderWorkersMap.set(
      w.worker_id,
      normalizeWorkerForHost(live ? { ...w, ...live } : w, !leaderOnline),
    )
  }
  for (const n of props.nodes || []) {
    if (n.node_type === 'leader-worker' || (n.host_id && leaderHostIds.has(n.host_id))) {
      leaderWorkersMap.set(n.worker_id, normalizeWorkerForHost(n, !leaderOnline))
    }
  }
  const leaderWorkers = sortWorkers(Array.from(leaderWorkersMap.values()))
  for (const w of leaderWorkers) assigned.add(w.worker_id)
  const lp = leaderWorkers[0]
  out.push({
    key: 'leader',
    host: leaderHostObj,
    title: '云主机 (Leader)',
    subtitle: leaderHostObj?.host_id || leaderHost || 'master',
    version: formatVersion(leaderHostObj?.version),
    isLeader: true,
    status: summarizeStatus(leaderWorkers, leaderOnline),
    onlineWorkers: leaderWorkers.filter((w) => w.status !== 'offline').length,
    totalWorkers: leaderWorkers.length,
    cpu: leaderOnline ? (leaderHostObj?.cpu ?? lp?.cpu ?? null) : null,
    memPct: leaderOnline
      ? calcMemPct(
          leaderHostObj?.mem_used_mb ?? lp?.mem_used_mb,
          leaderHostObj?.mem_total_mb ?? lp?.mem_total_mb,
        )
      : null,
    memAvailMb: leaderOnline ? (leaderHostObj?.mem_avail_mb ?? lp?.mem_avail_mb ?? null) : null,
    diskPercent: leaderOnline ? (leaderHostObj?.disk_percent ?? lp?.disk_percent ?? null) : null,
    batteryLevel: null,
    batteryCharging: null,
    workers: leaderWorkers.map(toWorkerRow),
  })

  // 2. Remote Hosts (sorted: online first, offline below)
  const otherHosts = (props.hosts || [])
    .filter((h) => {
      if (leaderHostObj && h.host_id === leaderHostObj.host_id) return false
      if (leaderHost && h.host_id === leaderHost) return false
      if (leaderMachine && h.machine_id === leaderMachine) return false
      return true
    })
    .sort((a, b) => Number(b.status === 'online') - Number(a.status === 'online'))

  for (const h of otherHosts) {
    const hostOnline = h.status === 'online'
    const wMap = new Map<string, WorkerNode>()
    for (const w of h.workers || []) {
      const live = nodeById.get(w.worker_id)
      wMap.set(w.worker_id, normalizeWorkerForHost(live ? { ...w, ...live } : w, !hostOnline))
    }
    for (const n of props.nodes || []) {
      if (n.host_id && n.host_id === h.host_id && !wMap.has(n.worker_id)) {
        wMap.set(n.worker_id, normalizeWorkerForHost(n, !hostOnline))
      }
    }
    const raw = sortWorkers(Array.from(wMap.values()))
    for (const w of raw) assigned.add(w.worker_id)
    const p = raw[0]
    out.push({
      key: `host:${h.host_id}`,
      host: h,
      title: h.name || h.host_id,
      subtitle: h.host_id,
      version: formatVersion(h.version),
      isLeader: false,
      status: summarizeStatus(raw, hostOnline),
      onlineWorkers: raw.filter((w) => w.status !== 'offline').length,
      totalWorkers: raw.length,
      cpu: hostOnline ? (h.cpu ?? p?.cpu ?? null) : null,
      memPct: hostOnline
        ? calcMemPct(h.mem_used_mb ?? p?.mem_used_mb, h.mem_total_mb ?? p?.mem_total_mb)
        : null,
      memAvailMb: hostOnline ? (h.mem_avail_mb ?? p?.mem_avail_mb ?? null) : null,
      diskPercent: hostOnline ? (h.disk_percent ?? p?.disk_percent ?? null) : null,
      batteryLevel: hostOnline ? (h.battery_level ?? p?.battery_level ?? null) : null,
      batteryCharging: hostOnline ? (h.battery_charging ?? p?.battery_charging ?? null) : null,
      workers: raw.map(toWorkerRow),
    })
  }

  // 3. Standalone legacy workers not linked to any registered host
  const standalone = (props.nodes || []).filter((n) => n?.worker_id && !assigned.has(n.worker_id))
  for (const n of standalone) {
    const online = n.status !== 'offline'
    out.push({
      key: `worker:${n.worker_id}`,
      host: null,
      title: n.name || n.worker_id,
      subtitle: n.worker_id,
      version: formatVersion(n.version),
      isLeader: false,
      status: n.status,
      onlineWorkers: online ? 1 : 0,
      totalWorkers: 1,
      cpu: online ? (n.cpu ?? null) : null,
      memPct: online ? calcMemPct(n.mem_used_mb, n.mem_total_mb) : null,
      memAvailMb: online ? (n.mem_avail_mb ?? null) : null,
      diskPercent: online ? (n.disk_percent ?? null) : null,
      batteryLevel: online ? (n.battery_level ?? null) : null,
      batteryCharging: online ? (n.battery_charging ?? null) : null,
      workers: [toWorkerRow(n)],
    })
  }

  return out
})

function loadTone(pct: number | null): string {
  if (pct == null) return ''
  if (pct >= 85) return 'text-red'
  if (pct >= 70) return 'text-gold'
  return ''
}

async function onSpawnHost(host: HostNode): Promise<void> {
  busyNode.value = `spawn:${host.host_id}`
  try {
    const res = await clusterApi.scaleHost(host.host_id, 'spawn')
    app.notify(`已向 ${host.name || host.host_id} 下发扩容指令 (${res.worker_id})`, 'ok')
    window.setTimeout(() => emit('refresh'), 1200)
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '扩容失败', 'err')
  } finally {
    busyNode.value = null
  }
}

async function onChangeRole(n: WorkerNode, nextType: string): Promise<void> {
  busyNode.value = n.worker_id
  try {
    await clusterApi.setNodeType(n.worker_id, nextType)
    app.notify(`已下发节点 ${n.name || n.worker_id} 角色切换`, 'ok')
    window.setTimeout(() => emit('refresh'), 1200)
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '切换失败', 'err')
  } finally {
    busyNode.value = null
  }
}

async function onDrainNode(n: WorkerNode): Promise<void> {
  if (confirmDrainId.value !== n.worker_id) {
    confirmDrainId.value = n.worker_id
    window.setTimeout(() => {
      if (confirmDrainId.value === n.worker_id) confirmDrainId.value = null
    }, 4000)
    return
  }
  confirmDrainId.value = null
  busyNode.value = n.worker_id
  try {
    await clusterApi.drainNode(n.worker_id)
    app.notify(`已排空节点 ${n.name || n.worker_id}`, 'ok')
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '排空失败', 'err')
  } finally {
    busyNode.value = null
  }
}

async function onDeleteNode(n: WorkerNode): Promise<void> {
  if (confirmDeleteId.value !== n.worker_id) {
    confirmDeleteId.value = n.worker_id
    window.setTimeout(() => {
      if (confirmDeleteId.value === n.worker_id) confirmDeleteId.value = null
    }, 4000)
    return
  }
  confirmDeleteId.value = null
  busyNode.value = n.worker_id
  try {
    const res = await clusterApi.deleteNode(n.worker_id)
    app.notify(
      res.online
        ? '记录已删除，但节点仍在线，将在下次心跳重新注册'
        : `已移除节点 ${n.name || n.worker_id}`,
      res.online ? 'info' : 'ok',
    )
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '删除失败', 'err')
  } finally {
    busyNode.value = null
  }
}
</script>

<template>
  <div class="nodes-panel">
    <div class="quorum-strip">
      <span class="pill" :class="quorumInfo.healthy ? 'green' : 'red'">
        {{ quorumInfo.healthy ? '存储健康' : 'Quorum 降级' }}
      </span>
      <span class="mono muted quorum-text">{{ quorumInfo.text }}</span>
    </div>

    <div class="host-list">
      <section
        v-for="grp in groups"
        :key="grp.key"
        class="host-group"
        :class="{ 'is-offline': grp.status === 'offline', 'is-open': isExpanded(grp.key) }"
      >
        <header
          class="host-head sym-grid"
          role="button"
          tabindex="0"
          :aria-expanded="isExpanded(grp.key)"
          @click="toggleExpand(grp.key)"
          @keydown.enter.prevent="toggleExpand(grp.key)"
          @keydown.space.prevent="toggleExpand(grp.key)"
        >
          <div class="col-left">
            <svg
              class="chevron"
              :class="{ open: isExpanded(grp.key) }"
              viewBox="0 0 16 16"
              fill="none"
              aria-hidden="true"
            >
              <path
                d="M6 3.5L10.5 8L6 12.5"
                stroke="currentColor"
                stroke-width="1.6"
                stroke-linecap="round"
                stroke-linejoin="round"
              />
            </svg>
            <StatusPill :status="grp.status" />
            <strong class="host-name">{{ grp.title }}</strong>
            <span class="mono faint host-sub">{{ grp.subtitle }}</span>
            <span v-if="grp.version" class="mono faint host-sub">{{ grp.version }}</span>
            <span
              class="pill mono worker-summary-pill"
              :class="grp.onlineWorkers > 0 ? 'green' : 'gray'"
            >
              {{ grp.onlineWorkers }}/{{ grp.totalWorkers }} 活跃
            </span>
          </div>

          <div class="col-mid host-metrics mono">
            <template v-if="grp.status !== 'offline'">
              <span v-if="grp.cpu != null">
                CPU <b :class="loadTone(grp.cpu)">{{ grp.cpu.toFixed(0) }}%</b>
              </span>
              <span v-if="grp.memPct != null">
                RAM <b :class="loadTone(grp.memPct)">{{ grp.memPct }}%</b>
              </span>
              <span v-if="grp.diskPercent != null">
                盘 <b>{{ grp.diskPercent.toFixed(0) }}%</b>
              </span>
              <span v-if="grp.batteryLevel != null">
                电量 <b>{{ Math.round(grp.batteryLevel) }}%{{ grp.batteryCharging ? '⚡' : '' }}</b>
              </span>
            </template>
            <span v-else class="faint">宿主机离线 · 点击展开查看记录</span>
          </div>

          <div class="col-right" @click.stop>
            <button
              v-if="grp.host"
              type="button"
              class="chip mini-btn"
              :disabled="
                grp.host.status !== 'online' ||
                grp.host.active_workers >= grp.host.max_workers ||
                busyNode === `spawn:${grp.host.host_id}`
              "
              @click="onSpawnHost(grp.host)"
            >
              {{
                busyNode === `spawn:${grp.host.host_id}`
                  ? '扩容中…'
                  : `+ 扩容 (${grp.onlineWorkers}/${grp.host.max_workers})`
              }}
            </button>
          </div>
        </header>

        <div v-if="isExpanded(grp.key)" class="host-body">
          <div v-if="!grp.workers.length" class="empty-workers faint">当前无执行节点记录</div>
          <div v-else class="worker-rows">
            <div
              v-for="wc in grp.workers"
              :key="wc.node.worker_id"
              class="worker-row sym-grid"
              :class="{ 'row-offline': wc.node.status === 'offline' }"
            >
              <div class="col-left">
                <StatusPill
                  :status="wc.node.status"
                  :phase="wc.node.update_phase"
                  :target-version="wc.node.target_version"
                />
                <span class="w-name mono">{{ wc.node.worker_id }}</span>
                <span class="pill" :class="wc.node.ephemeral ? 'blue' : 'gray'">
                  {{ wc.node.ephemeral ? '弹性' : grp.isLeader ? '兜底' : '常驻' }}
                </span>
                <span v-if="wc.hasNative" class="pill green mono">C99</span>
                <span v-if="wc.node.browser_awake && wc.node.status !== 'offline'" class="pill orange">
                  浏览器
                </span>
              </div>

              <div class="col-mid w-load">
                <div class="slot-inline mono">
                  <span class="slot-text">
                    槽位 {{ wc.node.status === 'offline' ? 0 : (wc.node.active_tasks ?? 0) }}/{{ wc.node.capacity ?? 0 }}
                  </span>
                  <div class="slot-bar">
                    <div
                      class="slot-bar-fill"
                      :class="wc.slotPct >= 90 ? 'crit' : wc.slotPct >= 70 ? 'warn' : 'ok'"
                      :style="{ width: `${wc.slotPct}%` }"
                    />
                  </div>
                </div>
                <div v-if="wc.shards.length" class="shard-pills">
                  <span v-for="src in wc.shards" :key="src" class="pill blue">
                    {{ mappings.sourceName(src) }}
                  </span>
                </div>
              </div>

              <div class="col-right w-actions">
                <select
                  v-if="wc.roleSwitch && wc.node.status !== 'offline'"
                  class="role-select"
                  :disabled="busyNode === wc.node.worker_id"
                  :value="wc.node.node_type === 'storage' ? 'storage' : 'worker'"
                  @change="onChangeRole(wc.node, ($event.target as HTMLSelectElement).value)"
                >
                  <option value="storage">存储节点</option>
                  <option value="worker">计算节点</option>
                </select>

                <button
                  v-if="wc.node.status === 'online' || wc.node.status === 'sleeping'"
                  type="button"
                  class="chip mini-btn"
                  @click="app.openExec(wc.node.worker_id)"
                >
                  终端
                </button>

                <button
                  v-if="
                    wc.node.ephemeral &&
                    (wc.node.status === 'online' || wc.node.status === 'sleeping')
                  "
                  type="button"
                  class="chip mini-btn danger"
                  :disabled="busyNode === wc.node.worker_id"
                  @click="onDrainNode(wc.node)"
                >
                  {{ confirmDrainId === wc.node.worker_id ? '确认?' : '排空' }}
                </button>

                <button
                  v-if="!grp.isLeader || wc.node.status === 'offline'"
                  type="button"
                  class="chip mini-btn danger"
                  :disabled="busyNode === wc.node.worker_id"
                  @click="onDeleteNode(wc.node)"
                >
                  {{ confirmDeleteId === wc.node.worker_id ? '确认?' : '删除' }}
                </button>
              </div>
            </div>
          </div>
        </div>
      </section>
    </div>
  </div>
</template>

<style scoped>
.nodes-panel {
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.quorum-strip {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}
.quorum-text {
  font-size: 12px;
}
.host-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.host-group {
  border-radius: var(--radius-md);
  background: var(--surface-2);
  border: 1px solid var(--line);
  overflow: hidden;
  transition: border-color 180ms var(--ease), box-shadow 180ms var(--ease);
}
.host-group.is-open {
  border-color: var(--line-strong);
  box-shadow: var(--shadow-sm);
}
.host-group.is-offline {
  opacity: 0.78;
}
.host-group.is-offline:hover {
  opacity: 1;
}

/* Strictly symmetric 3-column grid across headers and worker rows */
.sym-grid {
  display: grid;
  grid-template-columns: minmax(320px, 1.35fr) minmax(220px, 1fr) minmax(250px, 280px);
  align-items: center;
  gap: 16px;
}
@media (max-width: 960px) {
  .sym-grid {
    grid-template-columns: 1fr;
    gap: 10px;
  }
}
.col-left {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  min-width: 0;
}
.col-mid {
  display: flex;
  align-items: center;
  gap: 14px;
  flex-wrap: wrap;
  min-width: 0;
}
.col-right {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 6px;
  flex-wrap: nowrap;
}
@media (max-width: 960px) {
  .col-right {
    justify-content: flex-start;
    flex-wrap: wrap;
  }
}

.host-head {
  padding: 13px 16px;
  background: var(--surface);
  cursor: pointer;
  user-select: none;
  transition: background-color 160ms var(--ease);
}
.host-head:hover {
  background: var(--surface-hover);
}
.host-group.is-open .host-head {
  border-bottom: 1px solid var(--line);
}
.chevron {
  width: 15px;
  height: 15px;
  color: var(--muted);
  flex: none;
  transition: transform 220ms var(--spring-snappy), color 160ms var(--ease);
}
.chevron.open {
  transform: rotate(90deg);
  color: var(--accent);
}
.host-name {
  font-size: 14px;
  font-weight: 600;
}
.host-sub {
  font-size: 12px;
}
.worker-summary-pill {
  font-size: 11px;
}
.host-metrics {
  font-size: 12px;
  color: var(--muted);
}
.host-metrics b {
  color: var(--text);
}
.host-body {
  background: var(--surface-2);
}
.empty-workers {
  padding: 14px 16px;
  font-size: 12.5px;
}
.worker-rows {
  display: flex;
  flex-direction: column;
}
.worker-row {
  padding: 10px 16px 10px 38px;
  border-bottom: 1px solid var(--line);
}
.worker-row.row-offline {
  opacity: 0.68;
}
.worker-row:last-child {
  border-bottom: none;
}
.w-name {
  font-size: 12.5px;
  font-weight: 600;
  color: var(--text);
}
.w-load {
  flex-direction: column;
  align-items: stretch;
  gap: 6px;
}
.slot-inline {
  display: flex;
  align-items: center;
  gap: 10px;
  font-size: 12px;
  color: var(--muted);
}
.slot-text {
  width: 68px;
  flex: none;
}
.slot-bar {
  flex: 1;
  max-width: 150px;
  height: 6px;
  border-radius: var(--radius-pill);
  background: var(--line-strong);
  overflow: hidden;
}
.slot-bar-fill {
  height: 100%;
  border-radius: var(--radius-pill);
  transition: width 360ms var(--spring-fluid);
}
.slot-bar-fill.ok {
  background: var(--grad-jade);
}
.slot-bar-fill.warn {
  background: var(--grad-gold);
}
.slot-bar-fill.crit {
  background: var(--grad-rose);
}
.shard-pills {
  display: flex;
  gap: 5px;
  flex-wrap: wrap;
}
.mini-btn {
  height: 28px;
  padding: 0 10px;
  font-size: 12px;
  white-space: nowrap;
}
.role-select {
  height: 28px;
  padding: 0 8px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface);
  font-size: 12px;
}
</style>
