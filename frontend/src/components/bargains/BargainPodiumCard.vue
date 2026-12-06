<script setup lang="ts">
import { computed } from 'vue'
import PriceGauge from '@/components/common/PriceGauge.vue'
import type { BargainItem } from '@/types/api'
import { fmtMoney, fmtSignedMoney, fmtUtcCst, isHighlightGold } from '@/utils/format'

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
    class="podium-card"
    :class="`rank-${props.item.rank}`"
  >
    <div class="podium-head">
      <span class="rank-pill mono">
        #0{{ props.item.rank }} · {{ props.item.source_name || props.item.source }}
      </span>
      <div class="btn-row">
        <span class="pill green mono">
          净赚 {{ fmtSignedMoney(netProfit) }} · {{ roiTag }}
        </span>
        <button
          type="button"
          class="fav-btn"
          :class="{ on: props.item.favorite }"
          :title="props.item.favorite ? '取消收藏' : '收藏'"
          @click.prevent.stop="emit('toggleFavorite', props.item)"
        >
          {{ props.item.favorite ? '★' : '☆' }}
        </button>
      </div>
    </div>

    <div class="podium-pricing">
      <div class="podium-price tnum">{{ fmtMoney(props.item.price) }}</div>
      <div class="podium-fair">
        <strong class="fair-net tnum">净赚 {{ fmtSignedMoney(netProfit) }}</strong>
        <span class="fair-sub tnum">
          估出 {{ fmtMoney(props.item.fair_p50) }} · 差价 {{ fmtSignedMoney(grossProfit) }}
        </span>
      </div>
    </div>

    <PriceGauge
      :price="props.item.price"
      :fair-p25="props.item.fair_p25"
      :fair-p50="props.item.fair_p50"
      :fair-p75="props.item.fair_p75"
    />

    <div class="podium-title">{{ props.item.title }}</div>

    <div class="tag-list">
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
      <span v-for="rf in props.item.risk_flags || []" :key="rf" class="pill red">
        {{ rf }}
      </span>
    </div>

    <div class="podium-foot">
      <span class="faint mono foot-time">
        {{ fmtUtcCst(props.item.first_seen_at, { seconds: false }) }}
      </span>
      <div class="foot-actions">
        <button
          type="button"
          class="btn-explain"
          :title="props.isVipOrAdmin ? '查看分模块估价' : '仅限 VIP 会员及管理员'"
          @click.prevent.stop="emit('explain', props.item.id)"
        >
          {{ props.isVipOrAdmin ? '价值拆解' : 'VIP 拆解' }}
        </button>
        <span class="cta-link">前往 ↗</span>
      </div>
    </div>
  </a>
</template>

<style scoped>
.podium-card {
  display: flex;
  flex-direction: column;
  padding: 20px;
  border-radius: var(--radius);
  background: var(--surface);
  border: 1px solid var(--line);
  color: inherit;
  box-shadow: var(--shadow);
  transition: transform 220ms var(--spring-snappy), border-color 180ms var(--ease),
    box-shadow 220ms var(--ease);
}
.podium-card:hover {
  transform: translateY(-3px);
  border-color: var(--line-strong);
  box-shadow: 0 12px 30px rgba(15, 23, 42, 0.08);
}
:global(html[data-theme='dark']) .podium-card:hover {
  box-shadow: 0 14px 36px rgba(0, 0, 0, 0.56);
}
.podium-card.rank-1 {
  border-color: var(--accent-border);
}
.podium-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  margin-bottom: 12px;
}
.rank-pill {
  font-size: 12px;
  font-weight: 700;
  color: var(--text);
}
.podium-card.rank-1 .rank-pill {
  color: var(--accent);
}
.podium-pricing {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 10px;
}
.podium-price {
  font-size: 30px;
  font-weight: 700;
  letter-spacing: -0.03em;
  color: var(--text);
}
.podium-fair {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 2px;
}
.fair-net {
  font-size: 13.5px;
  color: var(--green);
}
.fair-sub {
  font-size: 11.5px;
  color: var(--faint);
}
.podium-title {
  font-size: 13.5px;
  font-weight: 500;
  line-height: 1.48;
  margin: 8px 0 10px;
  color: var(--text);
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.tag-list {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-bottom: 14px;
}
.podium-foot {
  margin-top: auto;
  padding-top: 12px;
  border-top: 1px solid var(--line);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.foot-time {
  font-size: 11.5px;
}
.foot-actions {
  display: flex;
  align-items: center;
  gap: 10px;
}
.cta-link {
  font-size: 12.5px;
  font-weight: 600;
  color: var(--accent);
}
</style>
