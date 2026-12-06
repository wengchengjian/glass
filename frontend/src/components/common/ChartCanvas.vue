<script setup lang="ts">
import { onMounted, onUnmounted, shallowRef, useTemplateRef, watch } from 'vue'
import {
  ArcElement,
  BarController,
  BarElement,
  CategoryScale,
  Chart,
  DoughnutController,
  Filler,
  Legend,
  LinearScale,
  LineController,
  LineElement,
  PointElement,
  Tooltip,
  type ChartConfiguration,
} from 'chart.js'

Chart.register(
  ArcElement,
  BarController,
  BarElement,
  CategoryScale,
  DoughnutController,
  Filler,
  Legend,
  LinearScale,
  LineController,
  LineElement,
  PointElement,
  Tooltip,
)

const props = defineProps<{
  config: ChartConfiguration
  height?: number
}>()

const canvasEl = useTemplateRef<HTMLCanvasElement>('canvasEl')
const chartInstance = shallowRef<Chart | null>(null)
let lastSignature = ''

function canUpdate(chart: Chart, config: ChartConfiguration): boolean {
  const prev = chart.config.data?.datasets || []
  const next = config.data?.datasets || []
  const prevType = (chart.config as { type?: string }).type
  const nextType = (config as { type?: string }).type
  return prevType === nextType && prev.length === next.length
}

function updateChart(chart: Chart, config: ChartConfiguration): void {
  // 数据与主题都没变时完全跳过，避免心跳触发无意义重绘
  const signature = JSON.stringify({
    data: config.data,
    theme: document.documentElement.dataset.theme || '',
  })
  if (signature === lastSignature) return
  lastSignature = signature

  chart.data.labels = config.data.labels ? [...config.data.labels] : []
  const next = config.data.datasets || []
  next.forEach((dataset, index) => {
    const target = chart.data.datasets[index] as unknown as Record<string, unknown>
    Object.assign(target, dataset)
    target.data = Array.isArray(dataset.data) ? [...dataset.data] : []
  })
  chart.options = config.options || {}
  // none：只更新数据，不重新播放入场动画
  chart.update('none')
}

function renderChart(): void {
  if (!canvasEl.value) return
  const config = props.config
  if (chartInstance.value && canUpdate(chartInstance.value, config)) {
    updateChart(chartInstance.value, config)
    return
  }
  if (chartInstance.value) {
    chartInstance.value.destroy()
    chartInstance.value = null
  }
  lastSignature = ''
  chartInstance.value = new Chart(canvasEl.value, config)
  lastSignature = JSON.stringify({
    data: config.data,
    theme: document.documentElement.dataset.theme || '',
  })
}

onMounted(renderChart)

watch(() => props.config, renderChart)

onUnmounted(() => {
  chartInstance.value?.destroy()
  chartInstance.value = null
})
</script>

<template>
  <div class="chart-wrap" :style="{ height: `${props.height ?? 210}px` }">
    <canvas ref="canvasEl" />
  </div>
</template>

<style scoped>
.chart-wrap {
  position: relative;
  width: 100%;
}
</style>
