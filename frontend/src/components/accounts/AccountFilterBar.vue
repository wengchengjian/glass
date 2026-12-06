<script setup lang="ts">
import { computed, reactive, shallowRef, watch } from 'vue'
import { useAuthStore } from '@/stores/auth'
import { useMappingsStore } from '@/stores/mappings'
import type { AgentOption, HotPick } from '@/types/api'

export interface AgentFilterEntry {
  name: string
  c: string
  r: string
}

export interface FilterCondition {
  id: number
  preset?: boolean
  field: string
  op: string
  value: string | { agents: AgentFilterEntry[] }
  editIndex?: number | null
}

export interface SortRow {
  field: string
  dir: 'asc' | 'desc'
}

export interface AccountQueryState {
  source: string
  game: string
  keyword: string
  minPrice: string
  maxPrice: string
  days: number
  hots: HotPick[]
  agentExact: boolean
  mode: 'all' | 'any'
  conditions: FilterCondition[]
  sorts: SortRow[]
}

const props = withDefaults(
  defineProps<{
    query: AccountQueryState
    trendMode?: boolean
    managedGame?: boolean
  }>(),
  {
    trendMode: false,
    managedGame: false,
  },
)

const emit = defineEmits<{
  search: []
  reset: []
  selectGame: [game: string]
}>()

const auth = useAuthStore()
const mappings = useMappingsStore()

const agentOptions = shallowRef<AgentOption[]>([])
const agentDraft = reactive<Record<number, string>>({})
const advancedOpen = shallowRef(false)
let nextCondId = 100

const advancedCount = computed(() => {
  let cnt = props.query.conditions.length
  if (!props.trendMode && props.query.sorts.length > 1) cnt += props.query.sorts.length - 1
  return cnt
})

const dimOptions = computed(() => mappings.dimOptionsFor(props.query.game))
const agentCap = computed(() => mappings.agentCapability(props.query.game))
const hotPicks = computed(() => mappings.hotPicksFor(props.query.game))
const togglePresets = computed(() =>
  (mappings.schemaFor(props.query.game).filters || []).filter((f) => f.kind === 'toggle'),
)

const sortOptions = computed(() => {
  const list = dimOptions.value.filter((o) => o.kind === 'num')
  const extra: Array<[string, string]> = [
    ['price', '价格'],
    ['created_at', '采集时间'],
  ]
  if (auth.isVipOrAdmin) extra.push(['value_ratio', '性价比'])
  for (const [key, label] of extra) {
    if (!list.some((o) => o.key === key)) {
      list.push({ key, label, kind: 'num' })
    }
  }
  return list
})

// 降级/普通成员的历史筛选里可能还留着性价比排序；入口隐藏后同步清掉，
// 避免下拉框显示空白项，也避免把该排序继续发给后端。
watch(
  () => auth.isVipOrAdmin,
  (vip) => {
    if (vip || !auth.isAuthenticated) return
    const kept = props.query.sorts.filter((row) => row.field !== 'value_ratio')
    if (kept.length !== props.query.sorts.length) {
      props.query.sorts = kept
      emit('search')
    }
  },
  { immediate: true },
)

const wantsAgentList = computed(() =>
  props.query.conditions.some((c) => !c.preset && c.field === 'agent'),
)

watch(
  [wantsAgentList, () => props.query.game],
  async ([wants, game]) => {
    if (wants) {
      agentOptions.value = await mappings.fetchAgents(game)
    }
  },
  { immediate: true },
)

function isPresetActive(tag: string): boolean {
  return props.query.conditions.some((c) => c.preset && c.value === tag)
}

function togglePreset(tag: string): void {
  const idx = props.query.conditions.findIndex((c) => c.preset && c.value === tag)
  if (idx >= 0) props.query.conditions.splice(idx, 1)
  else props.query.conditions.push({ id: nextCondId++, preset: true, field: 'tags', op: 'contains', value: tag })
  emit('search')
}

function isHotActive(pick: HotPick): boolean {
  return props.query.hots.some(
    (hot) => hot.name === pick.name && hot.c === pick.c && hot.r === pick.r,
  )
}

function hotPickLabel(pick: HotPick): string {
  return agentCap.value.progression && (pick.c || pick.r) ? `${pick.name} ${pick.c}+${pick.r}` : pick.name
}

function toggleHot(pick: HotPick): void {
  const idx = props.query.hots.findIndex(
    (hot) => hot.name === pick.name && hot.c === pick.c && hot.r === pick.r,
  )
  if (idx >= 0) props.query.hots.splice(idx, 1)
  else props.query.hots.push({ name: pick.name, c: pick.c, r: pick.r })
  emit('search')
}

function selectGame(game: string): void {
  if (props.managedGame) {
    emit('selectGame', props.query.game === game ? '' : game)
    return
  }
  props.query.game = props.query.game === game ? '' : game
  props.query.hots = []
  props.query.conditions = props.query.conditions.filter((c) => !c.preset)
  emit('search')
}

function addCondition(): void {
  const first = dimOptions.value[0] || { key: 'tags', kind: 'text' }
  props.query.conditions.push({
    id: nextCondId++,
    field: first.key,
    op: first.kind === 'text' ? 'contains' : '>=',
    value: first.key === 'agent' ? { agents: [] } : '',
  })
}

function removeCondition(idx: number): void {
  props.query.conditions.splice(idx, 1)
  emit('search')
}

function onFieldChange(cond: FilterCondition): void {
  const hit = dimOptions.value.find((o) => o.key === cond.field)
  cond.op = hit?.kind === 'text' ? 'contains' : '>='
  cond.value = cond.field === 'agent' ? { agents: [] } : ''
  cond.editIndex = null
}

function getAgentEntries(cond: FilterCondition): AgentFilterEntry[] {
  if (!cond.value || typeof cond.value !== 'object') {
    cond.value = { agents: [] }
  }
  return cond.value.agents
}

function commitAgentInput(cond: FilterCondition): void {
  const raw = (agentDraft[cond.id] || '').trim()
  agentDraft[cond.id] = ''
  if (!raw) return
  const list = getAgentEntries(cond)
  if (!list.some((a) => a.name === raw)) {
    list.push({ name: raw, c: '0', r: '0' })
  }
  cond.editIndex = list.findIndex((a) => a.name === raw)
}

function confirmAgentEdit(cond: FilterCondition): void {
  cond.editIndex = null
  emit('search')
}

function removeAgentEntry(cond: FilterCondition, idx: number): void {
  const list = getAgentEntries(cond)
  list.splice(idx, 1)
  cond.editIndex = null
  emit('search')
}

function agentChipText(a: AgentFilterEntry): string {
  if (!agentCap.value.progression) return a.name
  return a.c !== '' && a.r !== '' ? `${a.name} ${a.c}+${a.r}` : a.name
}

function toggleSortDir(row: SortRow): void {
  row.dir = row.dir === 'asc' ? 'desc' : 'asc'
  emit('search')
}

function addSortRow(): void {
  props.query.sorts.push({ field: '', dir: 'desc' })
}

function removeSortRow(idx: number): void {
  props.query.sorts.splice(idx, 1)
  emit('search')
}

function isTextField(key: string): boolean {
  return dimOptions.value.find((o) => o.key === key)?.kind === 'text'
}
</script>

<template>
  <div class="filters-wrap">
    <div v-if="hotPicks.length" class="hotbar">
      <span class="faint hot-label">热门标签</span>
      <button
        v-for="pick in hotPicks"
        :key="`${pick.name}-${pick.c}-${pick.r}`"
        type="button"
        class="chip"
        :class="{ active: isHotActive(pick) }"
        @click="toggleHot(pick)"
      >
        {{ hotPickLabel(pick) }}
      </button>
    </div>

    <div class="filterbar card tight">
      <div class="filter-row">
        <div class="field">
          <label for="f-source">来源</label>
          <select id="f-source" v-model="props.query.source" @change="emit('search')">
            <option value="">全部</option>
            <option v-for="(label, code) in mappings.sources" :key="code" :value="code">
              {{ label }}
            </option>
          </select>
        </div>

        <div class="field">
          <label for="f-days">时间</label>
          <select id="f-days" v-model.number="props.query.days" @change="emit('search')">
            <option :value="7">近 7 天</option>
            <option :value="30">近 30 天</option>
            <option :value="90">近 90 天</option>
          </select>
        </div>

        <div v-if="!props.trendMode" class="chips">
          <button
            v-for="game in mappings.gameNames"
            :key="game"
            type="button"
            class="chip"
            :class="{ active: props.query.game === game }"
            @click="selectGame(game)"
          >
            {{ game }}
          </button>
        </div>

        <div class="field keyword-field">
          <input
            v-model="props.query.keyword"
            aria-label="搜索标题或标签"
            placeholder="搜索标题 / 标签…"
            @keyup.enter="emit('search')"
          />
        </div>

        <div class="field">
          <label for="f-min">价格</label>
          <input
            id="f-min"
            v-model="props.query.minPrice"
            type="number"
            placeholder="最低"
            class="price-input mono"
            @keyup.enter="emit('search')"
          />
          <span class="faint">–</span>
          <input
            v-model="props.query.maxPrice"
            type="number"
            placeholder="最高"
            aria-label="最高价格"
            class="price-input mono"
            @keyup.enter="emit('search')"
          />
        </div>

        <button type="button" class="btn-primary search-btn" @click="emit('search')">检索</button>
        <button
          type="button"
          class="chip"
          :class="{ active: advancedOpen || advancedCount > 0 }"
          @click="advancedOpen = !advancedOpen"
        >
          高级筛选<span v-if="advancedCount > 0" class="mono"> · {{ advancedCount }}</span>
        </button>
        <button type="button" class="chip" @click="emit('reset')">重置</button>
      </div>

      <template v-if="advancedOpen || advancedCount > 0 || togglePresets.length > 0">
      <div v-if="advancedOpen || advancedCount > 0 || togglePresets.length > 0" class="filter-row sub-row">
        <button
          v-for="preset in togglePresets"
          :key="preset.tag || preset.label"
          type="button"
          class="chip"
          :class="{ active: isPresetActive(preset.tag || preset.label) }"
          @click="togglePreset(preset.tag || preset.label)"
        >
          {{ preset.label }}
        </button>

        <button
          type="button"
          class="chip"
          :class="{ active: props.query.mode === 'any' }"
          title="条件之间使用 AND（满足全部）还是 OR（满足任一）"
          @click="
            props.query.mode = props.query.mode === 'any' ? 'all' : 'any';
            emit('search')
          "
        >
          {{ props.query.mode === 'any' ? '满足任一' : '满足全部' }}
        </button>

        <template v-for="(cond, idx) in props.query.conditions" :key="cond.id">
          <div v-if="!cond.preset" class="field cond-field">
            <select v-model="cond.field" @change="onFieldChange(cond)">
              <option v-for="o in dimOptions" :key="o.key" :value="o.key">{{ o.label }}</option>
            </select>

            <template v-if="cond.field === 'agent'">
              <div class="agent-chips">
                <template v-for="(ag, aidx) in getAgentEntries(cond)" :key="`${ag.name}-${aidx}`">
                  <div v-if="cond.editIndex === aidx && agentCap.progression" class="agent-editor">
                    <span class="agent-name">{{ ag.name }}</span>
                    <select v-model="ag.c">
                      <option v-for="c in agentCap.c_max + 1" :key="c - 1" :value="String(c - 1)">
                        {{ c - 1 }}{{ agentCap.constellation }}
                      </option>
                    </select>
                    <select v-model="ag.r">
                      <option v-for="r in agentCap.r_max + 1" :key="r - 1" :value="String(r - 1)">
                        {{ r - 1 }}{{ agentCap.refinement }}
                      </option>
                    </select>
                    <button
                      type="button"
                      class="mini-icon ok"
                      @click="confirmAgentEdit(cond)"
                    >
                      ✓
                    </button>
                  </div>
                  <span
                    v-else
                    class="chip active agent-chip"
                    :title="
                      agentCap.progression
                        ? '点击修改' + agentCap.constellation + '/' + agentCap.refinement
                        : ''
                    "
                    @click="agentCap.progression && (cond.editIndex = aidx)"
                  >
                    {{ agentChipText(ag) }}
                    <button
                      type="button"
                      class="mini-icon"
                      @click.stop="removeAgentEntry(cond, aidx)"
                    >
                      ×
                    </button>
                  </span>
                </template>
              </div>
              <input
                v-model="agentDraft[cond.id]"
                type="text"
                list="glass-agent-options"
                placeholder="输入属性回车…"
                class="agent-input"
                @change="commitAgentInput(cond)"
                @keyup.enter="commitAgentInput(cond)"
              />
            </template>

            <template v-else>
              <select v-if="!isTextField(cond.field)" v-model="cond.op">
                <option value=">=">≥</option>
                <option value="<=">≤</option>
                <option value="=">=</option>
                <option value="!=">≠</option>
              </select>
              <input
                v-model="cond.value"
                :type="isTextField(cond.field) ? 'text' : 'number'"
                :placeholder="isTextField(cond.field) ? '包含…' : '值'"
                class="cond-val"
                @keyup.enter="emit('search')"
              />
            </template>

            <button type="button" class="mini-icon" @click="removeCondition(idx)">×</button>
          </div>
        </template>

        <datalist v-if="wantsAgentList" id="glass-agent-options">
          <option
            v-for="ag in agentOptions"
            :key="ag.name"
            :value="ag.name"
            :label="`${ag.count} 个账号`"
          />
        </datalist>

        <button type="button" class="chip" @click="addCondition">+ 条件</button>

        <div v-if="!props.trendMode" class="sort-group">
          <div v-for="(row, idx) in props.query.sorts" :key="idx" class="field">
            <label>{{ idx === 0 ? '排序' : '然后' }}</label>
            <select v-model="row.field" @change="emit('search')">
              <option value="">不排序</option>
              <option v-for="o in sortOptions" :key="o.key" :value="o.key">{{ o.label }}</option>
            </select>
            <button
              type="button"
              class="sort-dir"
              :title="row.dir === 'asc' ? '当前升序，点击改降序' : '当前降序，点击改升序'"
              @click="toggleSortDir(row)"
            >
              {{ row.dir === 'asc' ? '↑' : '↓' }}
            </button>
            <button
              v-if="props.query.sorts.length > 1"
              type="button"
              class="mini-icon"
              @click="removeSortRow(idx)"
            >
              ×
            </button>
          </div>
          <button type="button" class="chip" @click="addSortRow">+ 排序</button>
        </div>
      </div>
      </template>
    </div>
  </div>
</template>

<style scoped>
.filters-wrap {
  display: flex;
  flex-direction: column;
  gap: 10px;
  margin-bottom: 14px;
}
.hotbar {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.hot-label {
  font-size: 12px;
}
.filterbar {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.filter-row {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.sub-row {
  padding-top: 8px;
  border-top: 1px solid var(--line);
}
.keyword-field {
  flex: 1;
  min-width: 190px;
}
.keyword-field input {
  width: 100%;
}
.price-input {
  width: 68px;
}
.search-btn {
  height: 36px;
}
.cond-field {
  height: auto;
  min-height: 36px;
  padding: 4px 8px;
  flex-wrap: wrap;
}
.cond-val {
  width: 86px;
}
.agent-chips {
  display: flex;
  align-items: center;
  gap: 5px;
  flex-wrap: wrap;
}
.agent-chip {
  height: 26px;
  padding: 0 8px;
  font-size: 12px;
}
.agent-editor {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 2px 6px;
  border-radius: 8px;
  background: var(--gold-soft);
  border: 1px solid var(--gold-border);
  font-size: 12px;
}
.agent-name {
  font-weight: 600;
}
.agent-input {
  width: 105px;
}
.sort-group {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  margin-left: auto;
}
.sort-dir {
  border: none;
  background: transparent;
  color: var(--gold-bright);
  font-size: 14px;
  font-weight: 700;
  cursor: pointer;
  padding: 0 4px;
}
:global(html[data-theme='light']) .sort-dir {
  color: var(--gold);
}
.mini-icon {
  border: none;
  background: transparent;
  color: var(--faint);
  cursor: pointer;
  font-size: 14px;
  line-height: 1;
  padding: 0 3px;
}
.mini-icon:hover {
  color: var(--red);
}
.mini-icon.ok:hover {
  color: var(--green);
}
</style>


