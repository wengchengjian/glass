<script setup lang="ts">
import { computed, shallowRef, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import PriceGauge from '@/components/common/PriceGauge.vue'
import { bargainsApi } from '@/api'
import { useAppStore } from '@/stores/app'
import type { AccountComparablesResponse, ComparableAccount, ValuationData } from '@/types/api'
import { fmtMoney, fmtSignedMoney } from '@/utils/format'

const app = useAppStore()

const loading = shallowRef(false)
const errMsg = shallowRef('')
const data = shallowRef<ValuationData | null>(null)
const elapsedMs = shallowRef<number | null>(null)

const compsLoading = shallowRef(false)
const compsErr = shallowRef('')
const comparables = shallowRef<AccountComparablesResponse | null>(null)
const selectedCompId = shallowRef<number | null>(null)
const compareLoading = shallowRef(false)
const compareErr = shallowRef('')
const compareData = shallowRef<ValuationData | null>(null)
const valuationCache = new Map<number, ValuationData>()

function resetCompareState() {
  compsLoading.value = false
  compsErr.value = ''
  comparables.value = null
  selectedCompId.value = null
  compareLoading.value = false
  compareErr.value = ''
  compareData.value = null
}

async function loadComparables(accountId: number) {
  compsLoading.value = true
  compsErr.value = ''
  comparables.value = null
  try {
    const res = await bargainsApi.comparables(accountId)
    if (data.value?.account_id !== accountId) return
    comparables.value = res
  } catch (e) {
    if (data.value?.account_id !== accountId) return
    compsErr.value = e instanceof Error ? e.message : '加载同类型账号失败'
  } finally {
    if (data.value?.account_id === accountId) {
      compsLoading.value = false
    }
  }
}

async function toggleCompare(comp: ComparableAccount) {
  const targetId = data.value?.account_id
  if (targetId == null) return
  if (selectedCompId.value === comp.account_id) {
    selectedCompId.value = null
    compareData.value = null
    compareErr.value = ''
    return
  }
  selectedCompId.value = comp.account_id
  compareErr.value = ''
  const cached = valuationCache.get(comp.account_id)
  if (cached) {
    compareData.value = cached
    compareLoading.value = false
    return
  }
  compareData.value = null
  compareLoading.value = true
  try {
    const res = await bargainsApi.valuation(comp.account_id)
    valuationCache.set(comp.account_id, res)
    if (data.value?.account_id !== targetId || selectedCompId.value !== comp.account_id) return
    compareData.value = res
  } catch (e) {
    if (data.value?.account_id !== targetId || selectedCompId.value !== comp.account_id) return
    compareErr.value = e instanceof Error ? e.message : '无法加载对标账号拆解'
  } finally {
    if (data.value?.account_id === targetId && selectedCompId.value === comp.account_id) {
      compareLoading.value = false
    }
  }
}

watch(
  () => [app.valuationOpen, app.valuationAccountId, app.valuationPreloaded, app.valuationVipLocked] as const,
  async ([open, accountId, preloaded, vipLocked]) => {
    if (!open) return
    errMsg.value = ''
    resetCompareState()
    if (vipLocked) {
      data.value = null
      loading.value = false
      return
    }
    if (preloaded) {
      data.value = preloaded.data
      if (preloaded.data?.account_id != null) {
        valuationCache.set(preloaded.data.account_id, preloaded.data)
        void loadComparables(preloaded.data.account_id)
      }
      elapsedMs.value = preloaded.elapsedMs ?? null
      loading.value = false
      return
    }
    if (accountId == null) return
    loading.value = true
    data.value = null
    const t0 = performance.now()
    try {
      const res = await bargainsApi.valuation(accountId)
      if (app.valuationAccountId !== accountId) return
      valuationCache.set(res.account_id, res)
      data.value = res
      elapsedMs.value = Math.max(1, Math.round(performance.now() - t0))
      void loadComparables(res.account_id)
    } catch (e) {
      errMsg.value = e instanceof Error ? e.message : '无法拆解该账号'
    } finally {
      loading.value = false
    }
  },
)

const eyebrow = computed(() => {
  if (app.valuationVipLocked) return 'VIP FEATURE REQUIRED'
  if (!data.value) return `QUANTITATIVE DECOMPOSITION · #${app.valuationAccountId ?? ''}`
  const ms = elapsedMs.value != null ? ` · ${Math.round(elapsedMs.value)}ms` : ''
  return `${data.value.game || ''} · ${data.value.source_name || data.value.source || ''} · #${data.value.account_id}${ms}`
})

const title = computed(() => {
  if (app.valuationVipLocked) return '单账号详细价值拆解 · VIP 专享'
  if (loading.value) return '正在拆解账号价值构成…'
  if (errMsg.value) return '无法拆解该账号'
  return data.value?.title || `账号 #${data.value?.account_id ?? ''}`
})

const maxCompAbs = computed(() => {
  const comps = data.value?.components || []
  return Math.max(1, ...comps.map((c) => Math.abs(Number(c.amount || 0))))
})

const netProfit = computed(() => Number(data.value?.net_profit ?? data.value?.saving ?? 0))

const selectedComp = computed(() => {
  if (selectedCompId.value == null) return null
  return comparables.value?.items.find((it) => it.account_id === selectedCompId.value) ?? null
})

const compareComponentRows = computed(() => {
  const cur = data.value?.components || []
  const peer = compareData.value?.components || []
  const order: string[] = []
  const curMap = new Map<string, { label: string; amount: number }>()
  const peerMap = new Map<string, { label: string; amount: number }>()
  for (const c of cur) {
    order.push(c.key)
    curMap.set(c.key, { label: c.label || c.key, amount: Number(c.amount || 0) })
  }
  for (const c of peer) {
    if (!curMap.has(c.key)) order.push(c.key)
    peerMap.set(c.key, { label: c.label || c.key, amount: Number(c.amount || 0) })
  }
  return order.map((key) => {
    const a = curMap.get(key)
    const b = peerMap.get(key)
    const curAmt = a?.amount ?? 0
    const peerAmt = b?.amount ?? 0
    return {
      key,
      label: a?.label || b?.label || key,
      curAmt,
      peerAmt,
      diff: curAmt - peerAmt,
    }
  })
})
</script>

<template>
  <BaseModal
    :open="app.valuationOpen"
    max-width="980px"
    aria-label="账号价值拆解"
    @close="app.closeValuation()"
  >
    <div class="val-head">
      <div class="val-head-main">
        <div class="eyebrow">{{ eyebrow }}</div>
        <h2 class="val-title">{{ title }}</h2>
      </div>
      <div class="btn-row">
        <span class="engine-pill">
          {{
            app.valuationVipLocked
              ? '需 VIP 权限'
              : loading
                ? '计算中'
                : (data?.engine || 'demo').toUpperCase()
          }}
        </span>
        <button type="button" class="chip" @click="app.closeValuation()">关闭</button>
      </div>
    </div>

    <div v-if="app.valuationVipLocked" class="empty-state">
      当前账号角色为「普通成员」。查看每个资产模块的价格贡献瀑布需要 VIP 会员或管理员权限，请联系管理员升级角色。
    </div>

    <div v-else-if="loading" class="val-skeletons">
      <div class="skeleton" style="height: 100px" />
      <div class="skeleton" style="height: 220px; margin-top: 12px" />
    </div>

    <div v-else-if="errMsg" class="empty-state">{{ errMsg }}</div>

    <div v-else-if="data" class="val-body">
      <div class="val-summary-grid">
        <div class="val-kpi">
          <div class="stat-label">当前买入价</div>
          <div class="val-kpi-num mono">{{ fmtMoney(data.price) }}</div>
          <div class="stat-sub mono">
            {{
              data.upside_pct != null
                ? `账面升值 ${data.upside_pct >= 0 ? '+' : ''}${Math.round(data.upside_pct)}%`
                : '无标价'
            }}
            {{ data.value_ratio != null ? ` · 估/买 ${Number(data.value_ratio).toFixed(2)}x` : '' }}
          </div>
        </div>

        <div class="val-kpi">
          <div class="stat-label">公允出手价 P50</div>
          <div class="val-kpi-num mono text-gold">{{ fmtMoney(data.fair_p50) }}</div>
          <div class="stat-sub mono">
            挂牌估价 {{ fmtMoney(data.list_p50) }}
            <template v-if="Number(data.debiased_delta || 0) !== 0">
              （差额 {{ fmtSignedMoney(data.debiased_delta) }}）
            </template>
            <template v-if="Number(data.haggle_discount_pct || 0) > 0">
              · 含{{ data.haggle_discount_pct }}%议价折让
            </template>
          </div>
        </div>

        <div class="val-kpi">
          <div class="stat-label">{{ netProfit >= 0 ? '预计转手净赚' : '预计转手亏损' }}</div>
          <div class="val-kpi-num mono" :class="netProfit >= 0 ? 'text-jade' : 'text-red'">
            {{ fmtSignedMoney(netProfit) }}
          </div>
          <div class="stat-sub mono">
            扣8%手续费 · ROI
            {{
              data.roi_pct != null
                ? `${data.roi_pct >= 0 ? '+' : ''}${Math.round(data.roi_pct)}%`
                : '—'
            }}
            · P25急出 {{ data.safe_profit != null ? fmtSignedMoney(data.safe_profit) : '—' }}
          </div>
        </div>

        <div class="val-kpi">
          <div class="stat-label">套利信号</div>
          <div
            class="val-kpi-num"
            :class="
              data.is_bargain
                ? 'text-jade'
                : data.risk_flags?.length
                  ? 'text-red'
                  : netProfit > 0
                    ? 'text-cyan'
                    : ''
            "
          >
            {{
              data.is_bargain
                ? 'P25 急出稳赚'
                : data.risk_flags?.length
                  ? '含风险项'
                  : netProfit > 0
                    ? '正收益空间'
                    : '无盈利空间'
            }}
          </div>
          <div class="stat-sub">
            {{
              data.risk_flags?.length
                ? `风险：${data.risk_flags.join(' / ')}`
                : `区间 ${fmtMoney(data.fair_p25)} ~ ${fmtMoney(data.fair_p75)}`
            }}
          </div>
        </div>
      </div>

      <div class="val-gauge-box">
        <PriceGauge
          v-if="data.price != null && data.fair_p25 != null && data.fair_p75 != null && data.fair_p50 != null"
          :price="data.price"
          :fair-p25="data.fair_p25"
          :fair-p50="data.fair_p50"
          :fair-p75="data.fair_p75"
        />
        <div class="val-risks">
          <template v-if="data.risk_flags?.length">
            <span v-for="rf in data.risk_flags" :key="rf" class="pill red">⚠ {{ rf }}</span>
          </template>
          <span v-else class="pill blue">✓ 安全属性正常</span>
          <span v-if="data.score != null" class="pill gold mono">性价比评分 {{ data.score }}</span>
        </div>
      </div>

      <div class="val-section">
        <div class="section-title">
          <span>分模块价值构成</span>
          <span class="sub">价值拆解 · 各模块加总等于公允价</span>
          <span class="mono text-gold wf-total">合计 {{ fmtMoney(data.fair_p50) }}</span>
        </div>

        <div class="wf-list">
          <div v-for="c in data.components || []" :key="c.key" class="wf-row">
            <div class="wf-meta">
              <div class="wf-label">{{ c.label || c.key }}</div>
              <div class="wf-detail">{{ c.detail || '' }}</div>
            </div>
            <div class="wf-bar-wrap">
              <div
                class="wf-bar"
                :class="
                  c.key === 'base' || c.category === 'base'
                    ? 'base'
                    : Number(c.amount) < 0
                      ? 'neg'
                      : 'pos'
                "
                :style="{
                  width: `${Math.max(3, Math.min(100, (Math.abs(Number(c.amount || 0)) / maxCompAbs) * 100))}%`,
                }"
              />
            </div>
            <div
              class="wf-val mono"
              :class="
                c.key === 'base' || c.category === 'base'
                  ? 'base'
                  : Number(c.amount) < 0
                    ? 'neg'
                    : 'pos'
              "
            >
              <span>
                {{
                  c.key === 'base' || c.category === 'base'
                    ? fmtMoney(c.amount)
                    : fmtSignedMoney(c.amount)
                }}
              </span>
              <span class="wf-pct">{{ Number(c.pct || 0).toFixed(1) }}%</span>
            </div>
          </div>
        </div>
      </div>

      <div class="val-section">
        <div class="section-title">
          <span>同类型账号参考与对比</span>
          <span v-if="comparables?.summary?.median_price != null" class="sub mono">
            同类中位 {{ fmtMoney(comparables.summary.median_price) }}
            <template v-if="comparables.summary.sold_median_price != null">
              · 已售中位 {{ fmtMoney(comparables.summary.sold_median_price) }}
            </template>
          </span>
          <span
            v-if="comparables?.summary?.vs_median_pct != null"
            class="pill mono cmp-verdict-pill"
            :class="comparables.summary.vs_median_pct <= 0 ? 'jade' : 'red'"
          >
            {{
              comparables.summary.vs_median_pct <= 0
                ? `比同类便宜 ${Math.abs(comparables.summary.vs_median_pct)}%`
                : `比同类贵 +${comparables.summary.vs_median_pct}%`
            }}
          </span>
        </div>

        <div v-if="compsLoading" class="skeleton" style="height: 110px" />
        <div v-else-if="compsErr" class="faint cmp-empty">{{ compsErr }}</div>
        <div v-else-if="!comparables?.items?.length" class="faint cmp-empty">
          暂无同配置档次的相似账号样本
        </div>
        <div v-else class="cmp-list">
          <div
            v-for="comp in comparables.items"
            :key="comp.account_id"
            class="cmp-row"
            :class="{ active: selectedCompId === comp.account_id }"
          >
            <div class="cmp-main">
              <div class="cmp-badges">
                <span
                  class="pill"
                  :class="
                    !comp.is_active
                      ? comp.sold_status === 'BEAN_SOLD'
                        ? 'gold'
                        : 'blue'
                      : ''
                  "
                >
                  {{ !comp.is_active ? (comp.sold_status === 'BEAN_SOLD' ? '已成交' : '已下架') : '在售' }}
                </span>
                <span class="cmp-src">{{ comp.source_name || comp.source }}</span>
                <span class="pill mono">相似度 {{ comp.similarity_pct }}%</span>
                <span v-for="rf in (comp.risk_flags || []).slice(0, 2)" :key="rf" class="pill red">
                  {{ rf }}
                </span>
              </div>
              <div class="cmp-title">{{ comp.title || `账号 #${comp.account_id}` }}</div>
              <div v-if="comp.summary" class="cmp-summary mono">{{ comp.summary }}</div>
            </div>

            <div class="cmp-price-col mono">
              <div class="cmp-price">{{ fmtMoney(comp.price) }}</div>
              <div v-if="comp.price_diff != null" class="cmp-diff" :class="comp.price_diff <= 0 ? 'text-jade' : 'text-red'">
                {{
                  comp.price_diff <= 0
                    ? `当前便宜 ${fmtMoney(Math.abs(comp.price_diff))}`
                    : `当前贵 ${fmtMoney(comp.price_diff)}`
                }}
              </div>
              <div v-else-if="comp.fair_p50 != null" class="cmp-diff faint">
                公允 {{ fmtMoney(comp.fair_p50) }}
              </div>
            </div>

            <div class="cmp-actions">
              <button
                type="button"
                class="chip"
                :class="{ active: selectedCompId === comp.account_id }"
                @click="toggleCompare(comp)"
              >
                {{ selectedCompId === comp.account_id ? '已选中' : '对比' }}
              </button>
              <a
                v-if="comp.url"
                class="chip cmp-link"
                :href="comp.url"
                target="_blank"
                rel="noopener"
                title="查看原商品页"
              >
                ↗
              </a>
            </div>
          </div>
        </div>

        <div v-if="selectedCompId != null" class="cmp-panel">
          <div class="cmp-panel-head">
            <div class="cmp-panel-title">
              <span>双号逐项对比</span>
              <span class="sub">
                当前 #{{ data.account_id }} vs 对标 #{{ selectedCompId }}
                <template v-if="selectedComp">（相似度 {{ selectedComp.similarity_pct }}%）</template>
              </span>
            </div>
            <div class="btn-row">
              <button
                type="button"
                class="chip"
                @click="app.openValuation(selectedCompId)"
              >
                切换到该号拆解
              </button>
              <button
                type="button"
                class="chip"
                @click="selectedCompId = null; compareData = null"
              >
                收起对比
              </button>
            </div>
          </div>

          <div v-if="compareLoading" class="skeleton" style="height: 150px" />
          <div v-else-if="compareErr" class="faint cmp-empty">{{ compareErr }}</div>
          <template v-else-if="compareData">
            <div
              v-if="data.price != null && compareData.price != null"
              class="cmp-banner"
              :class="data.price <= compareData.price ? 'cheap' : 'pricy'"
            >
              <span>
                标价对比：当前号比对标号
                <b>{{
                  data.price <= compareData.price
                    ? `便宜 ${fmtMoney(compareData.price - data.price)}`
                    : `贵 ${fmtMoney(data.price - compareData.price)}`
                }}</b>
                （{{
                  compareData.price > 0
                    ? `${data.price <= compareData.price ? '' : '+'}${(((data.price - compareData.price) / compareData.price) * 100).toFixed(1)}%`
                    : '—'
                }}）
              </span>
              <span v-if="data.fair_p50 != null && compareData.fair_p50 != null" class="mono">
                配置公允价差：{{ fmtSignedMoney(data.fair_p50 - compareData.fair_p50) }}
              </span>
            </div>

            <div class="cmp-table-wrap">
              <table class="cmp-table">
                <thead>
                  <tr>
                    <th>对比维度</th>
                    <th class="num">当前账号 (#{{ data.account_id }})</th>
                    <th class="num">对标账号 (#{{ compareData.account_id }})</th>
                    <th class="num">差额 (当前-对标)</th>
                  </tr>
                </thead>
                <tbody>
                  <tr>
                    <td>挂牌/成交价</td>
                    <td class="num mono">{{ fmtMoney(data.price) }}</td>
                    <td class="num mono">{{ fmtMoney(compareData.price) }}</td>
                    <td
                      class="num mono"
                      :class="
                        data.price != null && compareData.price != null
                          ? data.price <= compareData.price
                            ? 'text-jade'
                            : 'text-red'
                          : ''
                      "
                    >
                      {{
                        data.price != null && compareData.price != null
                          ? fmtSignedMoney(data.price - compareData.price)
                          : '—'
                      }}
                    </td>
                  </tr>
                  <tr>
                    <td>公允出手价 P50</td>
                    <td class="num mono text-gold">{{ fmtMoney(data.fair_p50) }}</td>
                    <td class="num mono text-gold">{{ fmtMoney(compareData.fair_p50) }}</td>
                    <td class="num mono">
                      {{
                        data.fair_p50 != null && compareData.fair_p50 != null
                          ? fmtSignedMoney(data.fair_p50 - compareData.fair_p50)
                          : '—'
                      }}
                    </td>
                  </tr>
                  <tr>
                    <td>估 / 买性价比</td>
                    <td class="num mono">{{ data.value_ratio != null ? `${Number(data.value_ratio).toFixed(2)}x` : '—' }}</td>
                    <td class="num mono">{{ compareData.value_ratio != null ? `${Number(compareData.value_ratio).toFixed(2)}x` : '—' }}</td>
                    <td class="num mono">
                      {{
                        data.value_ratio != null && compareData.value_ratio != null
                          ? `${data.value_ratio - compareData.value_ratio >= 0 ? '+' : ''}${(data.value_ratio - compareData.value_ratio).toFixed(2)}x`
                          : '—'
                      }}
                    </td>
                  </tr>
                  <tr>
                    <td>预计转手净赚</td>
                    <td class="num mono">{{ data.net_profit != null ? fmtSignedMoney(data.net_profit) : '—' }}</td>
                    <td class="num mono">{{ compareData.net_profit != null ? fmtSignedMoney(compareData.net_profit) : '—' }}</td>
                    <td class="num mono">
                      {{
                        data.net_profit != null && compareData.net_profit != null
                          ? fmtSignedMoney(data.net_profit - compareData.net_profit)
                          : '—'
                      }}
                    </td>
                  </tr>
                  <tr>
                    <td>安全 / 风险标记</td>
                    <td class="num">{{ data.risk_flags?.length ? data.risk_flags.join(' / ') : '正常' }}</td>
                    <td class="num">{{ compareData.risk_flags?.length ? compareData.risk_flags.join(' / ') : '正常' }}</td>
                    <td class="num faint">—</td>
                  </tr>
                  <tr v-for="row in compareComponentRows" :key="row.key" class="cmp-sub-row">
                    <td>模块 · {{ row.label }}</td>
                    <td class="num mono">{{ fmtSignedMoney(row.curAmt) }}</td>
                    <td class="num mono">{{ fmtSignedMoney(row.peerAmt) }}</td>
                    <td class="num mono" :class="row.diff > 0 ? 'text-jade' : row.diff < 0 ? 'text-red' : ''">
                      {{ fmtSignedMoney(row.diff) }}
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
          </template>
        </div>
      </div>

      <div class="val-foot">
        <span class="faint foot-note">
          由示例估值公式根据明细属性计算，仅用于演示。
        </span>
        <a
          v-if="data.url"
          class="btn-gold"
          :href="data.url"
          target="_blank"
          rel="noopener"
        >
          前往{{ data.source_name || '原商品页' }} ↗
        </a>
      </div>
    </div>
  </BaseModal>
</template>

<style scoped>
.val-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 14px;
  margin-bottom: 18px;
  flex-wrap: wrap;
}
.val-title {
  margin: 0;
  font-size: 18px;
  font-weight: 700;
  line-height: 1.3;
}
.val-summary-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 10px;
  margin-bottom: 14px;
}
@media (max-width: 760px) {
  .val-summary-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
.val-kpi {
  padding: 12px 14px;
  border-radius: var(--radius-sm);
  background: var(--surface-2);
  border: 1px solid var(--line);
}
.val-kpi-num {
  font-size: 20px;
  font-weight: 700;
  margin-top: 4px;
}
.val-gauge-box {
  padding: 12px 14px;
  border-radius: var(--radius-sm);
  background: var(--surface-2);
  border: 1px solid var(--line);
  margin-bottom: 18px;
}
.val-risks {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 8px;
}
.val-section {
  margin-bottom: 18px;
}
.wf-total {
  margin-left: auto;
  font-size: 13px;
}
.wf-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.wf-row {
  display: grid;
  grid-template-columns: minmax(140px, 210px) 1fr 120px;
  align-items: center;
  gap: 12px;
  padding: 8px 10px;
  border-radius: var(--radius-xs);
  background: var(--surface-2);
}
@media (max-width: 660px) {
  .wf-row {
    grid-template-columns: 1fr;
    gap: 6px;
  }
}
.wf-label {
  font-size: 13px;
  font-weight: 600;
}
.wf-detail {
  font-size: 11.5px;
  color: var(--faint);
}
.wf-bar-wrap {
  height: 8px;
  border-radius: 999px;
  background: rgba(148, 163, 184, 0.14);
  overflow: hidden;
}
.wf-bar {
  height: 100%;
  border-radius: 999px;
}
.wf-bar.pos {
  background: var(--green);
}
.wf-bar.neg {
  background: var(--red);
}
.wf-bar.base {
  background: var(--gold);
}
.wf-val {
  display: flex;
  justify-content: flex-end;
  align-items: baseline;
  gap: 6px;
  font-size: 13px;
  font-weight: 600;
}
.wf-val.pos {
  color: var(--green);
}
.wf-val.neg {
  color: var(--red);
}
.wf-val.base {
  color: var(--gold-bright);
}
:global(html[data-theme='light']) .wf-val.base {
  color: var(--gold);
}
.wf-pct {
  font-size: 11px;
  color: var(--faint);
}
.val-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding-top: 14px;
  border-top: 1px solid var(--line);
  flex-wrap: wrap;
}
.foot-note {
  font-size: 12px;
}
.cmp-verdict-pill {
  margin-left: auto;
}
.cmp-empty {
  padding: 12px 14px;
  border-radius: var(--radius-sm);
  background: var(--surface-2);
  border: 1px dashed var(--line);
  font-size: 12.5px;
}
.cmp-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  max-height: 280px;
  overflow-y: auto;
  padding-right: 2px;
}
.cmp-row {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto auto;
  align-items: center;
  gap: 12px;
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  background: var(--surface-2);
  border: 1px solid var(--line);
}
.cmp-row.active {
  border-color: var(--gold-border);
  background: rgba(229, 185, 111, 0.08);
}
.cmp-main {
  min-width: 0;
}
.cmp-badges {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  margin-bottom: 4px;
}
.cmp-src {
  font-size: 11.5px;
  color: var(--faint);
}
.cmp-title {
  font-size: 13px;
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.cmp-summary {
  font-size: 11.5px;
  color: var(--faint);
  margin-top: 2px;
}
.cmp-price-col {
  text-align: right;
  white-space: nowrap;
}
.cmp-price {
  font-size: 14px;
  font-weight: 700;
}
.cmp-diff {
  font-size: 11.5px;
  margin-top: 2px;
}
.cmp-actions {
  display: flex;
  align-items: center;
  gap: 6px;
}
.cmp-link {
  text-decoration: none;
}
.cmp-panel {
  margin-top: 12px;
  padding: 14px;
  border-radius: var(--radius-sm);
  background: var(--surface-2);
  border: 1px solid var(--gold-border);
}
.cmp-panel-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
  margin-bottom: 10px;
}
.cmp-panel-title {
  display: flex;
  align-items: baseline;
  gap: 8px;
  font-size: 13.5px;
  font-weight: 700;
}
.cmp-panel-title .sub {
  font-size: 12px;
  font-weight: 400;
  color: var(--faint);
}
.cmp-banner {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 8px;
  padding: 8px 12px;
  border-radius: var(--radius-xs);
  font-size: 12.5px;
  margin-bottom: 10px;
}
.cmp-banner.cheap {
  background: rgba(46, 229, 157, 0.1);
  border: 1px solid rgba(46, 229, 157, 0.25);
}
.cmp-banner.pricy {
  background: rgba(244, 63, 94, 0.1);
  border: 1px solid rgba(244, 63, 94, 0.25);
}
.cmp-table-wrap {
  overflow-x: auto;
}
.cmp-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 12.5px;
}
.cmp-table th,
.cmp-table td {
  padding: 7px 8px;
  border-bottom: 1px solid var(--line);
  text-align: left;
}
.cmp-table th {
  font-size: 11.5px;
  color: var(--faint);
  font-weight: 600;
}
.cmp-table th.num,
.cmp-table td.num {
  text-align: right;
}
.cmp-sub-row td {
  color: var(--faint);
}
@media (max-width: 660px) {
  .cmp-row {
    grid-template-columns: 1fr;
  }
  .cmp-price-col {
    text-align: left;
  }
}
</style>
