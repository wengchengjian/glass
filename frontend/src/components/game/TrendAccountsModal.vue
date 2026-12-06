<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import AccountCard from '@/components/accounts/AccountCard.vue'
import { accountsApi } from '@/api'
import type { AccountItem } from '@/types/api'
import { useAuthStore } from '@/stores/auth'
import { useMappingsStore } from '@/stores/mappings'

const props = defineProps<{
  open: boolean
  game: string
  day: string
  filters: string
}>()

const emit = defineEmits<{ close: [] }>()

const auth = useAuthStore()
const mappings = useMappingsStore()

const items = ref<AccountItem[]>([])
const total = ref(0)
const page = ref(1)
const pageSize = 20
const loading = ref(false)
const error = ref('')
const keyword = ref('')
const minPrice = ref('')
const maxPrice = ref('')
const source = ref('')
const includeSold = ref(false)
const sort = ref('price_asc')
const wantedAgents: string[] = []

const pages = computed(() => Math.max(1, Math.ceil(total.value / pageSize)))

async function load(reset = false): Promise<void> {
  if (!props.open) return
  if (reset) page.value = 1
  loading.value = true
  error.value = ''
  try {
    const params = new URLSearchParams({
      game: props.game,
      page: String(page.value),
      size: String(pageSize),
      sort: sort.value,
    })
    if (props.filters) params.set('filters', props.filters)
    if (keyword.value.trim()) params.set('keyword', keyword.value.trim())
    if (minPrice.value !== '') params.set('min_price', minPrice.value)
    if (maxPrice.value !== '') params.set('max_price', maxPrice.value)
    if (source.value) params.set('source', source.value)
    if (includeSold.value) params.set('include_sold', 'true')
    const res = await accountsApi.list(params)
    items.value = res.items
    total.value = res.total
    page.value = res.page
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

function resetAndLoad(): void {
  keyword.value = ''
  minPrice.value = ''
  maxPrice.value = ''
  source.value = ''
  includeSold.value = false
  sort.value = 'price_asc'
  void load(true)
}

function turnPage(delta: number): void {
  const next = page.value + delta
  if (next < 1 || next > pages.value) return
  page.value = next
  void load()
}

async function toggleFavorite(account: AccountItem): Promise<void> {
  const next = !account.favorite
  await accountsApi.favorite(account.id, next)
  account.favorite = next
}

watch(
  () => [props.open, props.day] as const,
  ([open]) => {
    if (!open) return
    keyword.value = ''
    minPrice.value = ''
    maxPrice.value = ''
    source.value = ''
    includeSold.value = false
    sort.value = 'price_asc'
    void load(true)
  },
)
</script>

<template>
  <BaseModal :open="open" max-width="980px" aria-label="按日期的筛选账号" @close="emit('close')">
    <header class="ta-head">
      <div>
        <div class="eyebrow">TREND POINT · {{ day }}</div>
        <h3>筛选条件下的账号</h3>
        <p>共 {{ total }} 个账号 · 可继续按关键词、价格、来源筛选</p>
      </div>
      <button type="button" class="ta-close" aria-label="关闭" @click="emit('close')">✕</button>
    </header>

    <div class="ta-filters">
      <input v-model="keyword" type="search" placeholder="搜索标题 / 标签" @keydown.enter="load(true)" />
      <input v-model="minPrice" type="number" min="0" placeholder="最低价" />
      <input v-model="maxPrice" type="number" min="0" placeholder="最高价" />
      <select v-model="source">
        <option value="">全部来源</option>
        <option v-for="(label, code) in mappings.sources" :key="code" :value="code">{{ label }}</option>
      </select>
      <select v-model="sort">
        <option value="price_asc">价格从低到高</option>
        <option value="price_desc">价格从高到低</option>
        <option value="first_seen_at_desc">最新抓取</option>
      </select>
      <label class="ta-check"><input v-model="includeSold" type="checkbox" /> 含已下架</label>
      <button type="button" class="ta-btn primary" @click="load(true)">筛选</button>
      <button type="button" class="ta-btn" @click="resetAndLoad">重置</button>
    </div>

    <div v-if="loading" class="ta-state">加载中…</div>
    <div v-else-if="error" class="ta-state error">{{ error }}</div>
    <div v-else-if="!items.length" class="ta-state">该条件下没有账号。</div>
    <div v-else class="ta-list">
      <AccountCard
        v-for="account in items"
        :key="account.id"
        :account="account"
        :wanted-agents="wantedAgents"
        :is-vip-or-admin="auth.isVipOrAdmin"
        date-field="first_seen_at"
        @toggle-favorite="toggleFavorite"
      />
    </div>

    <footer v-if="pages > 1" class="ta-pager">
      <button type="button" class="ta-btn" :disabled="page <= 1" @click="turnPage(-1)">上一页</button>
      <span class="mono">{{ page }} / {{ pages }}</span>
      <button type="button" class="ta-btn" :disabled="page >= pages" @click="turnPage(1)">下一页</button>
    </footer>
  </BaseModal>
</template>

<style scoped>
.ta-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 14px;
}
.eyebrow {
  font-family: var(--font-mono);
  font-size: 10.5px;
  letter-spacing: 0.18em;
  color: var(--gold);
}
.ta-head h3 {
  margin: 4px 0 2px;
  font-size: 19px;
}
.ta-head p {
  margin: 0;
  font-size: 12px;
  color: var(--faint);
}
.ta-close {
  border: 1px solid var(--line);
  background: var(--surface-2);
  color: var(--muted);
  border-radius: 999px;
  padding: 5px 10px;
  cursor: pointer;
}
.ta-filters {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  align-items: center;
  padding: 10px;
  border: 1px solid var(--line);
  border-radius: 12px;
  background: var(--surface-2);
  margin-bottom: 14px;
}
.ta-filters input[type='search'],
.ta-filters input[type='number'],
.ta-filters select {
  height: 32px;
  border: 1px solid var(--line);
  border-radius: 8px;
  background: var(--surface-solid);
  color: var(--text);
  padding: 0 10px;
  font-size: 12px;
}
.ta-filters input[type='search'] {
  flex: 1;
  min-width: 200px;
}
.ta-filters input[type='number'] {
  width: 92px;
}
.ta-check {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-size: 12px;
  color: var(--muted);
}
.ta-btn {
  height: 32px;
  border: 1px solid var(--line);
  border-radius: 8px;
  background: var(--surface-solid);
  color: var(--muted);
  padding: 0 12px;
  font-size: 12px;
  cursor: pointer;
}
.ta-btn.primary {
  border-color: var(--gold-border);
  background: var(--gold-soft);
  color: var(--gold-bright);
}
.ta-btn:disabled {
  opacity: 0.45;
  cursor: default;
}
.ta-state {
  padding: 40px 0;
  text-align: center;
  color: var(--faint);
  font-size: 13px;
}
.ta-state.error {
  color: var(--red);
}
.ta-list {
  display: grid;
  gap: 10px;
}
.ta-pager {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 14px;
  margin-top: 14px;
  font-size: 12px;
  color: var(--faint);
}
</style>
