<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import IosSwitch from '@/components/common/IosSwitch.vue'
import { clusterApi } from '@/api'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import type { AdaptiveMode, AdaptiveSnapshot, AdaptiveStatus } from '@/types/api'

const props = defineProps<{
  open: boolean
  isLeader: boolean
}>()

const emit = defineEmits<{
  close: []
  saved: []
}>()

const app = useAppStore()
const mappings = useMappingsStore()

const status = ref<AdaptiveStatus | null>(null)
const drafts = ref<Record<string, { mode: AdaptiveMode; ceiling: string; target: string }>>({})
const loading = ref(false)
const toggling = ref(false)
const saving = ref('')
const error = ref('')

const sources = computed(() => status.value?.sources ?? [])
const autoCount = computed(() => sources.value.filter((row) => row.mode === 'auto').length)

watch(
  () => props.open,
  (open) => {
    if (open) void load()
  },
  { immediate: true },
)

async function load(): Promise<void> {
  loading.value = true
  error.value = ''
  try {
    status.value = await clusterApi.adaptiveStatus()
    drafts.value = Object.fromEntries(
      sources.value.map((row) => [
        row.source,
        {
          mode: row.mode,
          ceiling: row.ceiling_interval_ms == null ? '' : String(row.ceiling_interval_ms),
          target: (row.target_block_rate * 100).toFixed(2),
        },
      ]),
    )
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

async function toggleEnabled(next: boolean): Promise<void> {
  if (!props.isLeader || toggling.value) return
  toggling.value = true
  error.value = ''
  try {
    await clusterApi.setAdaptiveEnabled(next)
    await load()
    emit('saved')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    toggling.value = false
  }
}

function dirty(row: AdaptiveSnapshot): boolean {
  const draft = drafts.value[row.source]
  if (!draft) return false
  const ceiling = draft.ceiling.trim() === '' ? 0 : Number(draft.ceiling)
  const target = Number(draft.target)
  return (
    draft.mode !== row.mode ||
    ceiling !== (row.ceiling_interval_ms ?? 0) ||
    (Number.isFinite(target) && Math.abs(target / 100 - row.target_block_rate) > 1e-9)
  )
}

async function save(row: AdaptiveSnapshot): Promise<void> {
  if (!props.isLeader || saving.value) return
  const draft = drafts.value[row.source]
  if (!draft) return
  const targetPct = Number(draft.target)
  if (!Number.isFinite(targetPct) || targetPct < 0 || targetPct > 50) {
    app.notify('目标封禁率需在 0% 到 50% 之间', 'err')
    return
  }
  const rawCeiling = draft.ceiling.trim()
  const ceiling = rawCeiling === '' ? 0 : Math.round(Number(rawCeiling))
  if (rawCeiling !== '' && (!Number.isFinite(ceiling) || ceiling < 100 || ceiling > 60000)) {
    app.notify('ceiling 需在 100ms 到 60000ms 之间，留空表示回到基准', 'err')
    return
  }
  saving.value = row.source
  error.value = ''
  try {
    await clusterApi.saveAdaptiveSource(row.source, {
      mode: draft.mode,
      target_block_rate: targetPct / 100,
      ceiling_interval_ms: ceiling,
    })
    app.notify(`${mappings.sourceName(row.source)} 自适应策略已更新`, 'ok')
    await load()
    emit('saved')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    saving.value = ''
  }
}

function blockClass(row: AdaptiveSnapshot): string {
  if (row.attempts === 0) return 'muted'
  if (row.block_rate > row.target_block_rate * 2) return 'red'
  if (row.block_rate > row.target_block_rate) return 'orange'
  return 'green'
}

function armDelta(row: AdaptiveSnapshot): string {
  const adaptive = row.arms.find((arm) => arm.arm === 'adaptive')
  const fixed = row.arms.find((arm) => arm.arm === 'fixed')
  if (!adaptive || !fixed || fixed.pages_per_lease <= 0) return ''
  const pct = (adaptive.pages_per_lease / fixed.pages_per_lease - 1) * 100
  return `${pct >= 0 ? '+' : ''}${pct.toFixed(0)}% 页/租约`
}

function armDeltaClass(row: AdaptiveSnapshot): string {
  const adaptive = row.arms.find((arm) => arm.arm === 'adaptive')
  const fixed = row.arms.find((arm) => arm.arm === 'fixed')
  if (!adaptive || !fixed) return 'muted'
  return adaptive.pages_per_lease >= fixed.pages_per_lease ? 'green' : 'orange'
}

function armLabel(row: AdaptiveSnapshot, key: 'adaptive' | 'fixed'): string {
  const arm = row.arms.find((item) => item.arm === key)
  if (!arm) return '—'
  return `${arm.pages_per_lease.toFixed(2)} p/租约 · ${arm.cost_per_1k_valid_pages.toFixed(0)} IP/千页 · ${arm.attempts} 次`
}

const MODE_OPTIONS: Array<{ value: AdaptiveMode; label: string }> = [
  { value: 'off', label: '关闭' },
  { value: 'observe', label: '观察' },
  { value: 'auto', label: '自动' },
]
</script>

<template>
  <BaseModal :open="props.open" max-width="760px" aria-label="自适应调速" @close="emit('close')">
    <div class="adaptive-head">
      <div>
        <h2>自适应调速</h2>
        <p class="faint">
          控制器每 30 秒汇总近 15 分钟；同一站点 ≥3 个不同出口被封才降站点 ceiling，单 IP 只做租约隔离。
        </p>
      </div>
      <div class="adaptive-switch">
        <span class="faint">全局</span>
        <IosSwitch
          :model-value="status?.enabled ?? false"
          :disabled="!props.isLeader || toggling"
          aria-label="自适应总开关"
          @update:model-value="toggleEnabled"
        />
      </div>
    </div>

    <div class="adaptive-meta">
      <span class="pill" :class="status?.enabled ? 'green' : 'gray'">
        {{ status?.enabled ? '运行中' : '已停用' }}
      </span>
      <span class="faint">自动 {{ autoCount }}/{{ sources.length }} 站点</span>
      <span class="faint">全局开关仅当前 leader 进程有效；站点策略会持久化。</span>
    </div>

    <div v-if="error" class="pill red" style="margin: 10px 0">{{ error }}</div>
    <div v-if="loading && !sources.length" class="faint">加载中…</div>
    <div v-else-if="!sources.length" class="empty-state">
      控制器尚未产出快照（首次调度后 ≤30 秒）；若持续为空，检查 scheduler 是否在运行。
    </div>
    <div v-else class="adaptive-list">
      <div v-for="row in sources" :key="row.source" class="adaptive-card">
        <div class="adaptive-card-head">
          <div class="adaptive-name">
            <strong>{{ mappings.sourceName(row.source) }}</strong>
            <span class="mono faint">{{ row.source }}</span>
          </div>
          <div class="btn-row">
            <select
              v-model="drafts[row.source].mode"
              class="adaptive-select mono"
              :disabled="!props.isLeader || saving === row.source"
            >
              <option v-for="opt in MODE_OPTIONS" :key="opt.value" :value="opt.value">
                {{ opt.label }}
              </option>
            </select>
            <button
              type="button"
              class="chip mini-btn"
              :disabled="!props.isLeader || saving === row.source || !dirty(row)"
              @click="save(row)"
            >
              {{ saving === row.source ? '保存中…' : '保存' }}
            </button>
          </div>
        </div>

        <div class="adaptive-meta">
          <span class="pill" :class="blockClass(row)">
            封禁 {{ (row.block_rate * 100).toFixed(2) }}% / 目标 {{ (row.target_block_rate * 100).toFixed(1) }}%
          </span>
          <span class="faint">有效页/租约 {{ row.pages_per_lease.toFixed(2) }}</span>
          <span class="faint">业务有效 {{ row.business_valid_pages }}</span>
          <span class="faint">样本 {{ row.attempts }}</span>
          <span class="faint">被封出口 {{ row.blocked_egress }}</span>
          <span class="faint mono">
            {{ row.ceiling_interval_ms == null ? 'ceiling 基准' : `ceiling ${row.ceiling_interval_ms}ms` }}
            · 建议 {{ row.suggested_interval_ms == null ? '—' : `${row.suggested_interval_ms}ms` }}
          </span>
        </div>

        <div class="adaptive-ab">
          <span class="pill blue">自适应 {{ armLabel(row, 'adaptive') }}</span>
          <span class="pill gray">固定 {{ armLabel(row, 'fixed') }}</span>
          <span v-if="armDelta(row)" class="pill" :class="armDeltaClass(row)">{{ armDelta(row) }}</span>
        </div>

        <div class="adaptive-edit">
          <label>
            <span class="faint">ceiling (ms)</span>
            <input
              v-model="drafts[row.source].ceiling"
              class="adaptive-input mono"
              type="number"
              min="100"
              max="60000"
              step="100"
              placeholder="基准"
              :disabled="!props.isLeader || saving === row.source"
            />
          </label>
          <label>
            <span class="faint">目标封禁 (%)</span>
            <input
              v-model="drafts[row.source].target"
              class="adaptive-input mono"
              type="number"
              min="0"
              max="50"
              step="0.1"
              :disabled="!props.isLeader || saving === row.source"
            />
          </label>
          <span class="faint">
            ceiling 留空 = 回到基准；基准由站点调速的 rate_ms 决定。自动模式按 ceiling
            调速，观察模式只记录建议。
          </span>
        </div>
      </div>
    </div>
    <p v-if="!props.isLeader" class="faint leaders-note">只有 leader 可以修改自适应策略。</p>
  </BaseModal>
</template>

<style scoped>
.adaptive-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}
.adaptive-head h2 {
  margin: 0;
  font-size: 18px;
}
.adaptive-head p {
  margin: 4px 0 0;
  font-size: 12.5px;
  max-width: 560px;
}
.adaptive-switch {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}
.adaptive-meta {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  margin-top: 10px;
  font-size: 12px;
}
.adaptive-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
  margin-top: 14px;
  max-height: 440px;
  overflow-y: auto;
}
.adaptive-card {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px;
  border: 1px solid var(--line);
  border-radius: var(--radius-md);
  background: var(--surface-2);
}
.adaptive-card-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.adaptive-name {
  display: inline-flex;
  align-items: baseline;
  gap: 8px;
  font-size: 13px;
}
.adaptive-select {
  height: 28px;
  padding: 0 8px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface);
  font-size: 12px;
}
.adaptive-ab {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  font-size: 11.5px;
}
.adaptive-edit {
  display: flex;
  align-items: flex-end;
  gap: 12px;
  flex-wrap: wrap;
  font-size: 11.5px;
}
.adaptive-edit label {
  display: inline-flex;
  flex-direction: column;
  gap: 3px;
}
.adaptive-input {
  width: 110px;
  height: 28px;
  padding: 0 8px;
  border: 1px solid var(--line);
  border-radius: var(--radius-pill);
  background: var(--surface);
  font-size: 12px;
}
.leaders-note {
  margin-top: 10px;
  font-size: 12px;
}
</style>
