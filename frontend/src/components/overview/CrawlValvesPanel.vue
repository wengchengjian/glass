<script setup lang="ts">
import { computed, shallowRef, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import IosSwitch from '@/components/common/IosSwitch.vue'
import { clusterApi } from '@/api'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import type { CrawlSource, CrawlTarget, DetailProgressItem } from '@/types/api'

const props = defineProps<{
  targets: CrawlTarget[]
  sources: CrawlSource[]
  detailProgress: DetailProgressItem[]
  selectedSource: string
}>()

const emit = defineEmits<{
  refresh: []
}>()

const app = useAppStore()
const mappings = useMappingsStore()

const onlyAbnormal = shallowRef(false)
const showProgress = shallowRef(false)
const togglingKey = shallowRef<string | null>(null)
const selectedCellKey = shallowRef<string | null>(null)

const SOURCE_COLORS: Record<string, string> = {
  'demo-market': '#10b981',
  'demo-exchange': '#f59e0b',
}

interface MatrixCell {
  source: string
  game: string
  targets: CrawlTarget[]
  activeCount: number
  enabled: boolean
  mixed: boolean
  backward: boolean
  abnormal: boolean
}

function targetKey(t: CrawlTarget): string {
  return `${t.source}:${t.game_id}:${t.platform || ''}`
}

function isAbnormal(t: CrawlTarget): boolean {
  return Boolean(t.backfill_error) || t.backfill_status === 'failed' || Boolean(t.backfill_waiting)
}

function targetBlocked(t: CrawlTarget): boolean {
  return t.source_enabled === false || !t.enabled || togglingKey.value !== null
}

const columns = computed(() => {
  const srcList = props.sources.length
    ? props.sources.map((s) => ({ source: s.source, name: mappings.sourceName(s.source), enabled: s.enabled }))
    : [...new Set(props.targets.map((t) => t.source))].map((source) => ({
        source,
        name: mappings.sourceName(source),
        enabled: props.targets.every((t) => t.source !== source || t.source_enabled !== false),
      }))
  return srcList
    .filter((s) => !props.selectedSource || s.source === props.selectedSource)
    .map((s) => ({
      ...s,
      color: SOURCE_COLORS[s.source] || '#f43f5e',
    }))
})

const rows = computed(() => {
  const byGame = new Map<string, { game: string; cells: Record<string, MatrixCell>; hasAbnormal: boolean }>()
  for (const t of props.targets) {
    if (props.selectedSource && t.source !== props.selectedSource) continue
    const game = mappings.gameName(t.source, t.game_id)
    let row = byGame.get(game)
    if (!row) {
      row = { game, cells: {}, hasAbnormal: false }
      byGame.set(game, row)
    }
    const cell = (row.cells[t.source] ??= {
      source: t.source,
      game,
      targets: [],
      activeCount: 0,
      enabled: true,
      mixed: false,
      backward: false,
      abnormal: false,
    })
    cell.targets.push(t)
  }
  for (const row of byGame.values()) {
    for (const cell of Object.values(row.cells)) {
      cell.activeCount = Math.max(...cell.targets.map((t) => Number(t.active_count || 0)))
      cell.enabled = cell.targets.every((t) => t.enabled)
      cell.mixed = !cell.enabled && cell.targets.some((t) => t.enabled)
      cell.backward = cell.targets.some((t) => t.mode === 'backward')
      cell.abnormal = cell.targets.some(isAbnormal)
      row.hasAbnormal = row.hasAbnormal || cell.abnormal
    }
  }
  const list = [...byGame.values()].sort((a, b) => a.game.localeCompare(b.game, 'zh-CN'))
  return onlyAbnormal.value ? list.filter((r) => r.hasAbnormal) : list
})

const modalCell = computed<MatrixCell | null>(() => {
  const key = selectedCellKey.value
  if (!key) return null
  for (const r of rows.value) {
    for (const [src, cell] of Object.entries(r.cells)) {
      if (`${src}:${r.game}` === key) return cell
    }
  }
  return null
})

watch(modalCell, (c) => {
  if (!c) selectedCellKey.value = null
})

const progressRows = computed(() =>
  props.detailProgress
    .filter((r) => !props.selectedSource || r.source === props.selectedSource)
    .slice()
    .sort((a, b) => b.detail_missing - a.detail_missing || b.active_total - a.active_total),
)

function rowPct(r: DetailProgressItem): number {
  return r.active_total ? Math.round((r.detail_done / r.active_total) * 100) : 100
}

async function onToggleGroup(cell: MatrixCell, nextEnabled: boolean): Promise<void> {
  togglingKey.value = `cell:${cell.source}:${cell.game}`
  try {
    const pending = cell.targets.filter((t) => t.enabled !== nextEnabled)
    await Promise.all(
      pending.map((t) =>
        clusterApi.setCrawlTarget({
          source: t.source,
          game_id: t.game_id,
          platform: t.platform,
          enabled: nextEnabled,
        }),
      ),
    )
    app.notify(`${mappings.sourceName(cell.source)} · ${cell.game} 已${nextEnabled ? '启用' : '停用'}`, 'ok', 1800)
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '切换失败', 'err')
  } finally {
    togglingKey.value = null
  }
}

async function onToggleSingle(t: CrawlTarget, nextEnabled: boolean): Promise<void> {
  togglingKey.value = targetKey(t)
  try {
    await clusterApi.setCrawlTarget({
      source: t.source,
      game_id: t.game_id,
      platform: t.platform,
      enabled: nextEnabled,
    })
    app.notify(`${mappings.gameName(t.source, t.game_id)} 已${nextEnabled ? '启用' : '停用'}`, 'ok', 1800)
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '切换失败', 'err')
  } finally {
    togglingKey.value = null
  }
}

async function onSetMode(t: CrawlTarget, mode: 'forward' | 'backward'): Promise<void> {
  if ((t.mode || 'forward') === mode) return
  togglingKey.value = `mode:${targetKey(t)}`
  try {
    await clusterApi.setCrawlTarget({
      source: t.source,
      game_id: t.game_id,
      platform: t.platform,
      mode,
    })
    app.notify(`已切换为${mode === 'backward' ? '向后回填' : '向前增量'}`, 'ok', 1600)
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '切换模式失败', 'err')
  } finally {
    togglingKey.value = null
  }
}

async function onTargetAction(
  t: CrawlTarget,
  action: 'pause' | 'resume' | 'stop' | 'restart' | 'skip',
): Promise<void> {
  togglingKey.value = `act:${targetKey(t)}`
  try {
    await clusterApi.setCrawlTarget({
      source: t.source,
      game_id: t.game_id,
      platform: t.platform,
      action,
    })
    app.notify('操作已下发', 'ok', 1600)
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '操作失败', 'err')
  } finally {
    togglingKey.value = null
  }
}

async function onToggleSourceAll(sourceKey: string, enable: boolean): Promise<void> {
  const list = props.targets.filter((t) => t.source === sourceKey && t.enabled !== enable)
  if (!list.length) return
  togglingKey.value = `batch:${sourceKey}`
  try {
    await Promise.all(
      list.map((t) =>
        clusterApi.setCrawlTarget({
          source: t.source,
          game_id: t.game_id,
          platform: t.platform,
          enabled: enable,
        }),
      ),
    )
    app.notify(`${mappings.sourceName(sourceKey)} 已批量${enable ? '启用' : '停用'} ${list.length} 项`, 'ok')
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '批量切换失败', 'err')
  } finally {
    togglingKey.value = null
  }
}
</script>

<template>
  <div class="valves-panel">
    <div class="valves-bar">
      <div class="btn-row">
        <button
          type="button"
          class="chip mini-btn"
          :class="{ active: !showProgress }"
          @click="showProgress = false"
        >
          渠道阀门矩阵
        </button>
        <button
          type="button"
          class="chip mini-btn"
          :class="{ active: showProgress }"
          @click="showProgress = true"
        >
          详情抓取进度 ({{ progressRows.length }})
        </button>
      </div>

      <button
        v-if="!showProgress"
        type="button"
        class="chip mini-btn"
        :class="{ active: onlyAbnormal }"
        @click="onlyAbnormal = !onlyAbnormal"
      >
        仅看异常
      </button>
    </div>

    <!-- Matrix -->
    <div v-if="!showProgress" class="table-wrap">
      <table v-if="rows.length" class="table">
        <thead>
          <tr>
            <th>游戏</th>
            <th v-for="col in columns" :key="col.source">
              <div class="col-head">
                <span class="col-title">
                  <i class="col-dot" :style="{ background: col.color }" />
                  {{ col.name }}
                </span>
                <div class="col-ops">
                  <button
                    type="button"
                    class="tiny-link"
                    :disabled="togglingKey !== null"
                    @click="onToggleSourceAll(col.source, true)"
                  >
                    全开
                  </button>
                  <button
                    type="button"
                    class="tiny-link"
                    :disabled="togglingKey !== null"
                    @click="onToggleSourceAll(col.source, false)"
                  >
                    全停
                  </button>
                </div>
              </div>
            </th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="row in rows" :key="row.game">
            <td class="game-col">{{ row.game }}</td>
            <td
              v-for="col in columns"
              :key="col.source"
              :class="{ 'cell-abnormal': row.cells[col.source]?.abnormal }"
            >
              <div v-if="row.cells[col.source]" class="cell-wrap">
                <button
                  type="button"
                  class="cell-btn mono"
                  @click="selectedCellKey = `${col.source}:${row.game}`"
                >
                  <span>{{ row.cells[col.source].activeCount.toLocaleString('zh-CN') }}</span>
                  <span v-if="row.cells[col.source].backward" class="pill blue">回填</span>
                  <span v-if="row.cells[col.source].abnormal" class="pill red">异常</span>
                </button>
                <IosSwitch
                  size="sm"
                  :model-value="row.cells[col.source].enabled"
                  :mixed="row.cells[col.source].mixed"
                  :disabled="togglingKey !== null"
                  :aria-label="`${row.game} ${col.name} 开关`"
                  @update:model-value="onToggleGroup(row.cells[col.source], $event)"
                />
              </div>
              <span v-else class="faint">—</span>
            </td>
          </tr>
        </tbody>
      </table>
      <div v-else class="empty-state">
        {{ onlyAbnormal ? '当前没有异常渠道' : '暂无爬取目标配置' }}
      </div>
    </div>

    <!-- Detail Progress -->
    <div v-else class="progress-grid">
      <div v-if="!progressRows.length" class="empty-state">暂无在售账号详情进度</div>
      <div
        v-for="r in progressRows"
        :key="`${r.source}:${r.game_id}`"
        class="prog-card"
      >
        <div class="prog-top">
          <span class="pill blue">{{ mappings.sourceName(r.source) }}</span>
          <strong class="prog-game">{{ mappings.gameName(r.source, r.game_id) }}</strong>
          <span class="mono prog-pct" :class="rowPct(r) === 100 ? 'text-jade' : 'text-cyan'">
            {{ rowPct(r) }}%
          </span>
        </div>
        <div class="prog-track">
          <div
            class="prog-fill"
            :class="{ done: rowPct(r) === 100 }"
            :style="{ width: `${rowPct(r)}%` }"
          />
        </div>
        <div class="prog-meta mono faint">
          <span>待抓 {{ r.detail_missing.toLocaleString('zh-CN') }} / {{ r.active_total.toLocaleString('zh-CN') }}</span>
          <span>约 {{ r.remaining_tasks.toLocaleString('zh-CN') }} 任务</span>
        </div>
      </div>
    </div>

    <!-- Target Detail Sheet -->
    <BaseModal
      :open="!!modalCell"
      max-width="580px"
      aria-label="阀门详情"
      @close="selectedCellKey = null"
    >
      <template v-if="modalCell">
        <div class="section-title">
          <span>{{ mappings.sourceName(modalCell.source) }} · {{ modalCell.game }}</span>
          <button type="button" class="chip mini-btn right-auto" @click="selectedCellKey = null">
            关闭
          </button>
        </div>

        <div class="modal-targets">
          <div v-for="t in modalCell.targets" :key="targetKey(t)" class="modal-target-item">
            <div class="mt-head">
              <div class="btn-row">
                <span class="pill blue mono">{{ t.platform ? `p${t.platform}` : '默认' }}</span>
                <span class="mono muted">在售 {{ Number(t.active_count || 0).toLocaleString('zh-CN') }}</span>
                <span v-if="t.source_enabled === false" class="pill orange">来源已停用</span>
              </div>
              <IosSwitch
                size="sm"
                :model-value="t.enabled"
                :disabled="togglingKey !== null"
                @update:model-value="onToggleSingle(t, $event)"
              />
            </div>

            <div class="btn-row mt-controls">
              <button
                type="button"
                class="chip mini-btn"
                :class="{ active: (t.mode || 'forward') === 'forward' }"
                :disabled="targetBlocked(t)"
                @click="onSetMode(t, 'forward')"
              >
                向前增量
              </button>
              <button
                type="button"
                class="chip mini-btn"
                :class="{ active: t.mode === 'backward' }"
                :disabled="targetBlocked(t)"
                @click="onSetMode(t, 'backward')"
              >
                向后回填
              </button>
              <button
                type="button"
                class="chip mini-btn"
                :disabled="targetBlocked(t)"
                @click="onTargetAction(t, t.backfill_status === 'paused' ? 'resume' : 'pause')"
              >
                {{ t.backfill_status === 'paused' ? '继续' : '暂停' }}
              </button>
              <button
                type="button"
                class="chip mini-btn"
                :disabled="targetBlocked(t)"
                @click="onTargetAction(t, 'restart')"
              >
                重跑
              </button>
            </div>

            <div v-if="t.backfill_error" class="pill red" style="margin-top: 8px">
              {{ t.backfill_error }}
            </div>
          </div>
        </div>
      </template>
    </BaseModal>
  </div>
</template>

<style scoped>
.valves-panel {
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.valves-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.col-head {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.col-title {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12.5px;
  color: var(--text);
}
.col-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
}
.col-ops {
  display: flex;
  gap: 8px;
}
.tiny-link {
  border: none;
  background: transparent;
  color: var(--accent);
  font-size: 11px;
  font-weight: 500;
  padding: 0;
  cursor: pointer;
}
.tiny-link:hover {
  text-decoration: underline;
}
.game-col {
  font-weight: 600;
  white-space: nowrap;
}
.cell-abnormal {
  background: var(--red-soft);
}
.cell-wrap {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.cell-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  border: none;
  background: transparent;
  padding: 3px 6px;
  border-radius: 8px;
  font-size: 13px;
  cursor: pointer;
  transition: background-color 140ms var(--ease);
}
.cell-btn:hover {
  background: var(--surface-2);
}
.progress-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 12px;
}
@media (max-width: 900px) {
  .progress-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
@media (max-width: 600px) {
  .progress-grid {
    grid-template-columns: 1fr;
  }
}
.prog-card {
  padding: 14px;
  border-radius: var(--radius-md);
  background: var(--surface-2);
  border: 1px solid var(--line);
  display: flex;
  flex-direction: column;
  gap: 9px;
}
.prog-top {
  display: flex;
  align-items: center;
  gap: 7px;
}
.prog-game {
  font-size: 13px;
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.prog-pct {
  font-size: 13px;
  font-weight: 700;
}
.prog-track {
  height: 6px;
  border-radius: var(--radius-pill);
  background: var(--line);
  overflow: hidden;
}
.prog-fill {
  height: 100%;
  border-radius: var(--radius-pill);
  background: var(--accent);
  transition: width 400ms var(--spring-fluid);
}
.prog-fill.done {
  background: var(--green-fill);
}
.prog-meta {
  display: flex;
  justify-content: space-between;
  font-size: 11.5px;
}
.mini-btn {
  height: 28px;
  padding: 0 11px;
  font-size: 12px;
}
.right-auto {
  margin-left: auto;
}
.modal-targets {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.modal-target-item {
  padding: 14px;
  border-radius: var(--radius-md);
  background: var(--surface-2);
  border: 1px solid var(--line);
}
.mt-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  margin-bottom: 10px;
}
.mt-controls {
  gap: 6px;
}
</style>
