<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import { clusterApi } from '@/api'
import { useAppStore } from '@/stores/app'
import type { BudgetStatus, CrawlDiagnostics } from '@/types/api'

const props = defineProps<{
  open: boolean
  budget?: BudgetStatus
  isLeader: boolean
}>()

const emit = defineEmits<{
  close: []
  saved: []
}>()

const app = useAppStore()
const limit = ref('2000')
const saving = ref(false)
const loading = ref(false)
const diag = ref<CrawlDiagnostics | null>(null)

watch(
  () => props.open,
  (open) => {
    if (!open) return
    limit.value = String(props.budget?.limit ?? 2000)
    void loadDiag()
  },
  { immediate: true },
)

async function loadDiag(): Promise<void> {
  loading.value = true
  try {
    diag.value = await clusterApi.crawlDiagnostics('1h')
  } catch {
    // Keep the previous snapshot; the budget chip stays usable.
  } finally {
    loading.value = false
  }
}

async function save(): Promise<void> {
  const value = Number(limit.value)
  if (!Number.isFinite(value) || value < 0 || value > 1_000_000) {
    app.notify('预算需在 0 到 1,000,000 之间（0 = 关闭）', 'err')
    return
  }
  saving.value = true
  try {
    await clusterApi.saveDailyBudget(Math.floor(value))
    app.notify('每日代理预算已更新', 'ok')
    emit('saved')
    await loadDiag()
  } catch (error) {
    app.notify(error instanceof Error ? error.message : '保存失败', 'err')
  } finally {
    saving.value = false
  }
}

const statusLabel = computed(() => {
  if (!props.budget) return '未知'
  if (props.budget.exhausted) return '今日已用完'
  if (props.budget.paced_out) return '等待补充'
  return '正常'
})

const statusClass = computed(() => {
  if (!props.budget) return 'muted'
  if (props.budget.exhausted) return 'red'
  if (props.budget.paced_out) return 'orange'
  return 'green'
})

const remaining = computed(() => props.budget?.remaining_today ?? 0)
const used = computed(() => props.budget?.used ?? 0)
const limitValue = computed(() => props.budget?.limit ?? 0)
const refill = computed(() => props.budget?.refill_per_hour ?? 0)
const projection = computed(() => diag.value?.budget.projected_exhaustion_at || '—')
const flags = computed(() => diag.value?.flags.slice(0, 6) ?? [])
</script>

<template>
  <BaseModal :open="props.open" max-width="560px" aria-label="代理预算与诊断" @close="emit('close')">
    <div class="budget-head">
      <div>
        <h2>代理预算</h2>
        <p class="faint">自然日 00:00（Asia/Shanghai）重置，只计真实提取</p>
      </div>
      <span class="pill" :class="statusClass">{{ statusLabel }}</span>
    </div>

    <div class="budget-grid">
      <div class="stat">
        <span class="faint">今日已用</span>
        <strong>{{ used.toLocaleString() }} / {{ limitValue.toLocaleString() }}</strong>
      </div>
      <div class="stat">
        <span class="faint">今日剩余</span>
        <strong>{{ remaining.toLocaleString() }}</strong>
      </div>
      <div class="stat">
        <span class="faint">补充速率</span>
        <strong>{{ refill }}/h</strong>
      </div>
      <div class="stat">
        <span class="faint">预计耗尽</span>
        <strong class="mono">{{ projection }}</strong>
      </div>
    </div>

    <div class="budget-edit">
      <label for="daily-proxy-budget">每日上限</label>
      <input
        id="daily-proxy-budget"
        v-model="limit"
        type="number"
        min="0"
        max="1000000"
        step="100"
        :disabled="!props.isLeader || saving"
      />
      <button
        type="button"
        class="chip primary"
        :disabled="!props.isLeader || saving"
        @click="save"
      >
        {{ saving ? '保存中…' : '保存' }}
      </button>
    </div>
    <p v-if="!props.isLeader" class="faint">只有 leader 可以修改预算。</p>

    <div class="flags-head">
      <span>诊断标记</span>
      <button type="button" class="chip mini" :disabled="loading" @click="loadDiag">
        {{ loading ? '刷新中…' : '刷新' }}
      </button>
    </div>
    <div v-if="!flags.length" class="empty-state">当前窗口没有异常标记</div>
    <ul v-else class="flag-list">
      <li v-for="flag in flags" :key="`${flag.code}:${flag.scope}`">
        <span class="pill" :class="flag.severity === 'error' ? 'red' : flag.severity === 'warn' ? 'orange' : 'blue'">
          {{ flag.code }}
        </span>
        <span>{{ flag.message }}</span>
      </li>
    </ul>
  </BaseModal>
</template>

<style scoped>
.budget-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}
.budget-head h2 {
  margin: 0;
  font-size: 18px;
}
.budget-head p {
  margin: 4px 0 0;
  font-size: 12.5px;
}
.budget-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 10px;
  margin: 18px 0;
}
.stat {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 10px 12px;
  border: 1px solid var(--line);
  border-radius: var(--radius-md);
  background: var(--surface-2);
  font-size: 12.5px;
}
.stat strong {
  font-size: 16px;
}
.budget-edit {
  display: flex;
  align-items: center;
  gap: 10px;
}
.budget-edit label {
  font-size: 13px;
  font-weight: 600;
}
.budget-edit input {
  width: 120px;
  height: 32px;
  padding: 0 10px;
  border: 1px solid var(--line);
  border-radius: var(--radius-pill);
  background: var(--surface-2);
}
.flags-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin: 18px 0 8px;
  font-size: 12.5px;
  font-weight: 600;
}
.flag-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin: 0;
  padding: 0;
  list-style: none;
  max-height: 220px;
  overflow-y: auto;
}
.flag-list li {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  font-size: 12.5px;
  line-height: 1.45;
}
</style>
