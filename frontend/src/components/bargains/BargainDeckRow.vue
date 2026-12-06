<script setup lang="ts">
import { computed } from 'vue'
import type { BargainItem } from '@/types/api'
import { fmtMoney, fmtSignedMoney, isHighlightGold } from '@/utils/format'

const props = defineProps<{
  item: BargainItem
  isVipOrAdmin: boolean
}>()

const emit = defineEmits<{
  toggleFavorite: [item: BargainItem]
  explain: [accountId: number]
}>()

const href = computed(() => props.item.url || undefined)
const netProfit = computed(() => Number(props.item.net_profit ?? props.item.saving ?? 0))
const grossProfit = computed(() => Number(props.item.gross_profit ?? props.item.saving ?? 0))
const roiTag = computed(() => {
  const r = Number(props.item.roi_pct ?? 0)
  return `${r >= 0 ? '+' : ''}${Math.round(r)}%`
})
const safeProfit = computed(() => Number(props.item.safe_profit ?? 0))
const topHighlights = computed(() => (props.item.highlights || []).slice(0, 5))
</script>

<template>
  <a
    :href="href"
    target="_blank"
    rel="noopener"
    class="bargain-row"
    :class="{ 'is-strong': props.item.is_bargain }"
  >
    <div class="rank-num mono">#{{ String(props.item.rank).padStart(2, '0') }}</div>

    <div class="row-body">
      <div class="row-title">{{ props.item.title }}</div>
      <div class="tag-list">
        <span class="pill blue">{{ props.item.source_name || props.item.source }}</span>
        <span v-if="safeProfit > 0" class="pill green mono">
          P25稳赚 {{ fmtSignedMoney(safeProfit) }}
        </span>
        <span
          v-for="h in topHighlights"
          :key="h"
          class="pill"
          :class="isHighlightGold(h) ? 'gold' : ''"
        >
          {{ h }}
        </span>
        <span v-for="rf in props.item.risk_flags || []" :key="rf" class="pill red">{{ rf }}</span>
      </div>
    </div>

    <div class="row-side">
      <div class="row-price-line">
        <button
          type="button"
          class="fav-btn"
          :class="{ on: props.item.favorite }"
          :title="props.item.favorite ? '取消收藏' : '收藏'"
          @click.prevent.stop="emit('toggleFavorite', props.item)"
        >
          {{ props.item.favorite ? '★' : '☆' }}
        </button>
        <span class="row-price tnum">{{ fmtMoney(props.item.price) }}</span>
      </div>
      <span class="pill mono" :class="netProfit > 0 ? 'green' : 'red'">
        净赚 {{ fmtSignedMoney(netProfit) }} · {{ roiTag }}
      </span>
      <div class="row-sub tnum">
        估出 {{ fmtMoney(props.item.fair_p50) }} · 差价 {{ fmtSignedMoney(grossProfit) }}
      </div>
      <button
        type="button"
        class="btn-explain"
        @click.prevent.stop="emit('explain', props.item.id)"
      >
        {{ props.isVipOrAdmin ? '价值拆解' : 'VIP 拆解' }}
      </button>
    </div>
  </a>
</template>

<style scoped>
.bargain-row {
  display: grid;
  grid-template-columns: 48px minmax(0, 1fr) auto;
  align-items: center;
  gap: 14px;
  padding: 14px 14px;
  border-radius: var(--radius-md);
  color: inherit;
  border-bottom: 1px solid var(--line);
  transition: background-color 160ms var(--ease), transform 180ms var(--spring-snappy);
}
.bargain-row:last-child {
  border-bottom: none;
}
.bargain-row:hover {
  background: var(--surface-hover);
  transform: translateX(2px);
}
.rank-num {
  font-size: 15px;
  font-weight: 700;
  color: var(--faint);
  text-align: center;
}
.bargain-row.is-strong .rank-num {
  color: var(--green);
}
.row-body {
  min-width: 0;
}
.row-title {
  font-size: 14px;
  font-weight: 500;
  margin-bottom: 7px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--text);
}
.tag-list {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.row-side {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 5px;
}
.row-price-line {
  display: flex;
  align-items: center;
  gap: 4px;
}
.row-price {
  font-size: 19px;
  font-weight: 700;
  color: var(--text);
}
.row-sub {
  font-size: 11.5px;
  color: var(--faint);
}
@media (max-width: 720px) {
  .bargain-row {
    grid-template-columns: 1fr;
  }
  .rank-num {
    text-align: left;
  }
  .row-side {
    align-items: flex-start;
  }
}
</style>
