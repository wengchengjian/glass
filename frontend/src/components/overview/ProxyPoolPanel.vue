<script setup lang="ts">
import { computed, shallowRef } from 'vue'
import IosSwitch from '@/components/common/IosSwitch.vue'
import BudgetModal from './BudgetModal.vue'
import { clusterApi } from '@/api'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import type { OverviewResponse } from '@/types/api'

const props = defineProps<{
  proxy?: OverviewResponse['proxy']
  isLeader: boolean
}>()

const emit = defineEmits<{
  refresh: []
}>()

const app = useAppStore()
const mappings = useMappingsStore()
const busy = shallowRef<string | null>(null)
const budgetOpen = shallowRef(false)

const budget = computed(() => props.proxy?.budget)
const budgetClass = computed(() => {
  const b = budget.value
  if (!b) return 'muted'
  if (b.exhausted) return 'red'
  if (b.paced_out) return 'orange'
  return 'green'
})

const overview = computed(() => {
  const p = props.proxy
  const leases = p?.leases || []
  return {
    enabled: Boolean(p?.enabled),
    fallback: (p?.fallback || 'raise') as 'direct' | 'static' | 'raise',
    leases,
    lastError: p?.last_error || '',
  }
})

function ttlPct(lease: { remaining?: number; ttl?: number }): number {
  const ttl = Math.max(1, Number(lease.ttl || 55))
  const rem = Math.max(0, Number(lease.remaining || 0))
  return Math.max(0, Math.min(100, Math.round((rem / ttl) * 100)))
}

async function onToggle(next: boolean): Promise<void> {
  if (!props.isLeader || busy.value) return
  busy.value = 'toggle'
  try {
    const res = await clusterApi.saveProxyPool({ enabled: next })
    app.notify(`出口代理池已${next ? '启用' : '停用'}`, res.persisted === false ? 'err' : 'ok')
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '切换失败', 'err')
  } finally {
    busy.value = null
  }
}

async function onChangeFallback(event: Event): Promise<void> {
  const fallback = (event.target as HTMLSelectElement).value as 'direct' | 'static' | 'raise'
  if (!props.isLeader || busy.value) return
  busy.value = 'fallback'
  try {
    await clusterApi.saveProxyPool({ fallback })
    app.notify(`回落策略已切换为 ${fallback}`, 'ok')
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '切换失败', 'err')
  } finally {
    busy.value = null
  }
}

async function onKick(egress?: string): Promise<void> {
  if (!egress || !props.isLeader || busy.value) return
  busy.value = `inv:${egress}`
  try {
    const res = await clusterApi.invalidateProxy(egress, 'manual')
    app.notify(res.removed ? `已踢出出口 ${egress}` : `出口 ${egress} 已不在池中`, 'ok')
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '操作失败', 'err')
  } finally {
    busy.value = null
  }
}
</script>

<template>
  <div class="proxy-panel">
    <div class="proxy-controls-bar">
      <div class="budget-inline">
        <span class="faint proxy-hint">代理余量与缓存率已置顶显示，下方可即时切换池开关或踢出异常出口。</span>
        <button
          type="button"
          class="pill budget-chip"
          :class="budgetClass"
          @click="budgetOpen = true"
        >
          今日 IP {{ (budget?.used ?? 0).toLocaleString() }}/{{ (budget?.limit ?? 0).toLocaleString() }}
        </button>
      </div>
      <div v-if="props.isLeader" class="btn-row">
        <select
          class="fallback-select"
          :value="overview.fallback"
          :disabled="busy !== null"
          @change="onChangeFallback"
        >
          <option value="raise">暂停等待 (raise)</option>
          <option value="static">静态代理 (static)</option>
          <option value="direct">直连 (direct)</option>
        </select>
        <IosSwitch
          :model-value="overview.enabled"
          :disabled="busy !== null"
          aria-label="代理池总开关"
          @update:model-value="onToggle"
        />
      </div>
    </div>

    <div v-if="overview.lastError" class="pill red mono">{{ overview.lastError }}</div>

    <div v-if="!overview.leases.length" class="empty-state">当前无活跃短效出口租约</div>
    <div v-else class="table-wrap">
      <table class="table">
        <thead>
          <tr>
            <th>目标来源</th>
            <th>模式</th>
            <th>代理出口 IP</th>
            <th>绑定节点</th>
            <th>剩余 TTL</th>
            <th class="text-right">操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="(lease, idx) in overview.leases" :key="lease.egress || idx">
            <td>
              <span class="pill blue">
                {{ !lease.source || lease.source === 'global' ? '全局' : mappings.sourceName(lease.source) }}
              </span>
            </td>
            <td>
              <span class="pill" :class="lease.exclusive ? 'orange' : 'green'">
                {{ lease.exclusive ? '独占' : '共享' }}
              </span>
            </td>
            <td class="mono ip-cell">{{ lease.egress || '动态出口' }}</td>
            <td class="mono muted">{{ lease.worker_id || lease.identity || 'shared' }}</td>
            <td>
              <div class="ttl-inline mono">
                <div class="ttl-track">
                  <div class="ttl-fill" :style="{ width: `${ttlPct(lease)}%` }" />
                </div>
                <span class="faint">{{ lease.remaining != null ? `${Math.round(lease.remaining)}s` : '—' }}</span>
              </div>
            </td>
            <td class="text-right">
              <button
                v-if="props.isLeader && lease.egress"
                type="button"
                class="chip mini-btn danger"
                :disabled="busy !== null"
                @click="onKick(lease.egress)"
              >
                踢出
              </button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <BudgetModal
      :open="budgetOpen"
      :budget="budget"
      :is-leader="props.isLeader"
      @close="budgetOpen = false"
      @saved="emit('refresh')"
    />
  </div>
</template>

<style scoped>
.proxy-panel {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.proxy-controls-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.budget-inline {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}
.budget-chip {
  cursor: pointer;
  border: 0;
}
.budget-chip.muted {
  opacity: 0.75;
}
.proxy-hint {
  font-size: 12.5px;
}
.fallback-select {
  height: 30px;
  padding: 0 10px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface-2);
  font-size: 12px;
}
.ip-cell {
  font-weight: 600;
  color: var(--accent);
}
.ttl-inline {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  font-size: 12px;
}
.ttl-track {
  width: 72px;
  height: 5px;
  border-radius: var(--radius-pill);
  background: var(--line-strong);
  overflow: hidden;
}
.ttl-fill {
  height: 100%;
  border-radius: var(--radius-pill);
  background: var(--grad-brand);
  transition: width 360ms var(--ease);
}
.mini-btn {
  height: 26px;
  padding: 0 10px;
  font-size: 11.5px;
}
.text-right {
  text-align: right;
}
</style>
