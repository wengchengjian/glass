<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type { AccountItem } from '@/types/api'
import { useMappingsStore } from '@/stores/mappings'
import { computedTier, fmtUtcCst } from '@/utils/format'

const props = withDefaults(
  defineProps<{
    account: AccountItem
    wantedAgents: string[]
    isVipOrAdmin: boolean
    dateField?: 'created_at' | 'first_seen_at'
  }>(),
  { dateField: 'created_at' },
)

const emit = defineEmits<{
  toggleFavorite: [account: AccountItem]
  explain: [accountId: number]
}>()

const mappings = useMappingsStore()

const titleEl = ref<HTMLElement | null>(null)
const titleExpanded = ref(false)
const titleCanExpand = ref(false)

function measureTitle(): void {
  const el = titleEl.value
  if (!el || !el.clientHeight || titleExpanded.value) return
  titleCanExpand.value = el.scrollHeight > el.clientHeight + 1
}

function toggleTitle(): void {
  titleExpanded.value = !titleExpanded.value
  if (!titleExpanded.value) void nextTick(measureTitle)
}

watch(
  () => props.account.title,
  () => {
    titleExpanded.value = false
    void nextTick(measureTitle)
  },
)

const href = computed(() => props.account.url || undefined)
const gameTitle = computed(() => mappings.gameName(props.account.source, props.account.game_id))
const sourceTitle = computed(() => mappings.sourceName(props.account.source))

const rankedTags = computed(() => {
  const voidShorts = mappings.hotPicksFor(gameTitle.value).map((pick) => pick.name.split('·')[0])
  const rank = (tag: string): number => {
    const name = tag.includes(' ') ? tag.slice(0, tag.lastIndexOf(' ')) : tag
    const short = name.split('·')[0]
    if (voidShorts.includes(short)) return 0
    if (props.wantedAgents.some((w) => tag.includes(w))) return 1
    return 2
  }
  return (props.account.tags || []).slice().sort((a, b) => rank(a) - rank(b)).slice(0, 4)
})

onMounted(() => {
  void nextTick(measureTitle)
  window.addEventListener('resize', measureTitle)
})

onBeforeUnmount(() => {
  window.removeEventListener('resize', measureTitle)
})

const predInfo = computed(() => {
  const pred = props.account.predicted_price
  if (!pred) return null
  const gap = Number(props.account.price_gap || 0)
  const pct = Math.round(Math.abs(gap) * 100)
  let label = '接近估值'
  if (Math.abs(gap) > 1) label = '同档差异大'
  else if (gap <= -0.05) label = `低于估值 ${pct}%`
  else if (gap >= 0.05) label = `高于估值 ${pct}%`
  const cheap = gap <= -0.1 && Math.abs(gap) <= 1
  return {
    text: `估 ¥${Math.round(pred)} · ${label}`,
    cheap,
  }
})
</script>

<template>
  <a
    :href="href"
    target="_blank"
    rel="noopener"
    class="acct-card"
    :class="{ 'acct-deal': predInfo?.cheap }"
  >
    <div class="acct-main">
      <div class="acct-title-wrap">
        <div ref="titleEl" class="acct-title" :class="{ clamped: !titleExpanded }">
          {{ props.account.title || '（无标题）' }}
        </div>
        <button
          v-if="titleCanExpand"
          type="button"
          class="title-toggle"
          @click.prevent.stop="toggleTitle"
        >
          {{ titleExpanded ? '收起' : '展开' }}
        </button>
      </div>
      <div class="acct-meta">
        <span
          v-for="c in props.account.computed || []"
          :key="c.label"
          class="pill mono"
          :class="computedTier(Number(c.value))"
        >
          {{ c.label }} {{ Math.round(Number(c.value) * 10) / 10 }}
        </span>
        <span class="pill blue">{{ sourceTitle }}</span>
        <span class="pill">{{ gameTitle }}</span>
        <span v-if="props.account.summary?.level" class="pill mono">
          Lv.{{ props.account.summary.level }}
        </span>
        <span v-if="props.account.summary?.rarity" class="pill mono">
          R{{ props.account.summary.rarity }}
        </span>
        <span v-for="t in rankedTags" :key="t" class="pill green">{{ t }}</span>
      </div>
    </div>

    <div class="acct-side">
      <div class="price-row">
        <button
          type="button"
          class="fav-btn"
          :class="{ on: props.account.favorite }"
          :title="props.account.favorite ? '取消收藏' : '收藏'"
          @click.prevent.stop="emit('toggleFavorite', props.account)"
        >
          {{ props.account.favorite ? '★' : '☆' }}
        </button>
        <span class="acct-price tnum">¥{{ props.account.price ?? '—' }}</span>
      </div>

      <div
        v-if="predInfo"
        class="pred-line tnum"
        :class="{ low: predInfo.cheap }"
      >
        {{ predInfo.text }}
      </div>

      <div class="source-time mono">
        {{ fmtUtcCst(props.account[props.dateField], { year: true, seconds: false }) }}
      </div>

      <button
        type="button"
        class="btn-explain"
        @click.prevent.stop="emit('explain', props.account.id)"
      >
        {{ props.isVipOrAdmin ? '价值拆解' : 'VIP 拆解' }}
      </button>
    </div>
  </a>
</template>

<style scoped>
.acct-card {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 16px 18px;
  border-radius: var(--radius);
  background: var(--surface);
  border: 1px solid var(--line);
  box-shadow: var(--shadow-sm);
  color: inherit;
  transition: border-color 180ms var(--ease), transform 200ms var(--spring-snappy),
    box-shadow 200ms var(--ease);
}
.acct-card:hover {
  border-color: var(--line-strong);
  transform: translateY(-2px);
  box-shadow: var(--shadow);
}
.acct-card.acct-deal {
  border-color: rgba(52, 199, 89, 0.35);
}
.acct-main {
  min-width: 0;
  flex: 1;
}
.acct-title-wrap {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  margin-bottom: 9px;
}
.acct-title {
  flex: 1;
  min-width: 0;
  font-size: 14px;
  font-weight: 500;
  line-height: 1.45;
  color: var(--text);
}
.acct-title.clamped {
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.title-toggle {
  flex: none;
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--accent);
  font-size: 12px;
  font-weight: 500;
  line-height: 1.45;
  white-space: nowrap;
  cursor: pointer;
}
.title-toggle:hover {
  text-decoration: underline;
}
.acct-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 5px;
}
.acct-side {
  flex: none;
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 5px;
}
.price-row {
  display: flex;
  align-items: center;
  gap: 4px;
}
.acct-price {
  font-size: 21px;
  font-weight: 700;
  letter-spacing: -0.025em;
  color: var(--text);
}
.pred-line {
  font-size: 11.5px;
  color: var(--muted);
}
.pred-line.low {
  color: var(--green);
  font-weight: 600;
}
.source-time {
  font-size: 11px;
  color: var(--faint);
}
@media (max-width: 720px) {
  .acct-card {
    flex-direction: column;
    align-items: stretch;
  }
  .acct-side {
    align-items: flex-start;
    padding-top: 10px;
    border-top: 1px solid var(--line);
  }
}
</style>
