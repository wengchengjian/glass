<script setup lang="ts">
import { computed } from 'vue'
import { fmtMoney } from '@/utils/format'

const props = defineProps<{
  price: number
  fairP25: number
  fairP50: number
  fairP75: number
}>()

const layout = computed(() => {
  const lo = Math.min(props.price, props.fairP25) * 0.88
  const hi = Math.max(props.fairP75, props.price) * 1.08
  const span = Math.max(hi - lo, 1)
  const pct = (val: number) => Math.max(4, Math.min(96, ((val - lo) / span) * 100))

  const left = pct(props.fairP25)
  const right = pct(props.fairP75)
  return {
    bandLeft: `${left}%`,
    bandWidth: `${Math.max(5, right - left)}%`,
    p50Left: `${pct(props.fairP50)}%`,
    markerLeft: `${pct(props.price)}%`,
  }
})
</script>

<template>
  <div class="gauge">
    <div class="gauge-track">
      <div
        class="gauge-band"
        :style="{ left: layout.bandLeft, width: layout.bandWidth }"
      />
      <div
        class="gauge-p50"
        :style="{ left: layout.p50Left }"
        :title="`公允价 ${fmtMoney(props.fairP50)}`"
      />
      <div
        class="gauge-thumb"
        :style="{ left: layout.markerLeft }"
        :title="`当前标价 ${fmtMoney(props.price)}`"
      />
    </div>
    <div class="gauge-labels mono">
      <span>P25 {{ fmtMoney(props.fairP25) }}</span>
      <span>P50 {{ fmtMoney(props.fairP50) }}</span>
      <span>P75 {{ fmtMoney(props.fairP75) }}</span>
    </div>
  </div>
</template>

<style scoped>
.gauge {
  margin: 12px 0 8px;
}
.gauge-track {
  position: relative;
  height: 10px;
  border-radius: var(--radius-pill);
  background: var(--surface-2);
}
.gauge-band {
  position: absolute;
  top: 0;
  bottom: 0;
  border-radius: var(--radius-pill);
  background: linear-gradient(90deg, #34c759 0%, #ff9500 58%, #ff3b30 100%);
  opacity: 0.78;
  transition: left 420ms var(--spring-fluid), width 420ms var(--spring-fluid);
}
.gauge-p50 {
  position: absolute;
  top: -2px;
  bottom: -2px;
  width: 2px;
  border-radius: 2px;
  background: var(--text);
  opacity: 0.45;
  transform: translateX(-50%);
  transition: left 420ms var(--spring-fluid);
}
.gauge-thumb {
  position: absolute;
  top: 50%;
  width: 18px;
  height: 18px;
  border-radius: var(--radius-pill);
  background: rgba(255, 255, 255, 0.86);
  border: 1.5px solid rgba(15, 23, 42, 0.14);
  box-shadow: 0 3px 10px rgba(15, 23, 42, 0.2), inset 0 1px 0 rgba(255, 255, 255, 0.95);
  backdrop-filter: blur(8px);
  -webkit-backdrop-filter: blur(8px);
  transform: translate(-50%, -50%);
  transition: left 460ms var(--spring-snappy);
}
:global(html[data-theme='dark']) .gauge-thumb {
  background: rgba(245, 245, 247, 0.92);
  border-color: rgba(255, 255, 255, 0.4);
  box-shadow: 0 3px 12px rgba(0, 0, 0, 0.55);
}
.gauge-labels {
  display: flex;
  justify-content: space-between;
  font-size: 11px;
  color: var(--faint);
  margin-top: 7px;
}
</style>
