<script setup lang="ts">
import { computed, onMounted, onUnmounted, shallowRef, useTemplateRef, watch } from 'vue'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import {
  CHINA_HIGHLIGHT_POLYGON,
  PROXY_POOL_CITIES,
  resolveProxyCity,
  resolveRealNodeCity,
  TARGET_SITE_CITIES,
  WORLD_POLYGONS,
  type LonLat,
} from './globeGeo'
import type { CrawlSource, HostNode, OverviewResponse, WorkerNode } from '@/types/api'

export interface GlobeFocusState {
  id: string
  kind: 'real' | 'proxy' | 'target'
  name: string
  subtitle: string
  source?: string
  metricLabel: string
  metricValue: string
}

const props = defineProps<{
  ov: OverviewResponse | null
  nodes: WorkerNode[]
  hosts: HostNode[]
  sources: CrawlSource[]
  selectedSource: string
}>()

const emit = defineEmits<{
  'update:selectedSource': [value: string]
  'focus-change': [focus: GlobeFocusState | null]
}>()

const app = useAppStore()
const mappings = useMappingsStore()

type SourceHealthState = 'unknown' | 'healthy' | 'degraded' | 'broken' | 'disabled'

const SOURCE_HEALTH_LABEL: Record<SourceHealthState, string> = {
  healthy: '可爬取',
  degraded: '降级',
  broken: '不可爬取，已自动暂停',
  disabled: '已手动停用',
  unknown: '状态未知',
}

const SOURCE_HEALTH_REASON: Record<string, string> = {
  waf: '反爬拦截',
  fatal: '解析/请求失败',
  auth_expired: '登录态失效',
}

const sourceHealthBySlug = computed<Record<string, SourceHealthState>>(() => {
  const map: Record<string, SourceHealthState> = {}
  for (const row of props.sources || []) {
    map[row.source] = !row.enabled ? 'disabled' : (row.health ?? 'unknown')
  }
  return map
})

function sourceHealthOf(slug?: string): SourceHealthState {
  return (slug && sourceHealthBySlug.value[slug]) || 'unknown'
}

function sourceHealthTitle(slug?: string): string {
  const row = props.sources?.find((item) => item.source === slug)
  if (!row) return SOURCE_HEALTH_LABEL.unknown
  const label = SOURCE_HEALTH_LABEL[sourceHealthOf(slug)]
  const reason = row.health_reason
    ? (SOURCE_HEALTH_REASON[row.health_reason] ?? row.health_reason)
    : ''
  return reason ? `${label}：${reason}` : label
}

const canvasRef = useTemplateRef<HTMLCanvasElement>('canvasRef')
const wrapRef = useTemplateRef<HTMLDivElement>('wrapRef')

interface RenderCity {
  id: string
  kind: 'real' | 'proxy' | 'target'
  name: string
  subtitle: string
  lon: number
  lat: number
  weight: number
  countLabel: string
  metricLabel: string
  metricValue: string
  source?: string
  egressList?: string[]
  labelOffsetX?: number
  labelOffsetY?: number
  bars: Array<{ dLon: number; dLat: number; h: number; phase: number }>
}

interface RouteChain {
  id: string
  realId: string
  proxyId: string
  targetId: string
  source: string
  speed: number
  phase: number
}

const focusedId = shallowRef<string | null>(null)
const hoveredId = shallowRef<string | null>(null)
const isDragging = shallowRef(false)

function makeCityBars(seed: number, count: number, maxH: number) {
  const bars: Array<{ dLon: number; dLat: number; h: number; phase: number }> = []
  let s = seed || 1337
  const rand = () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0
    return s / 4294967296
  }
  // Tight, sleek 3-spire architectural cluster (<= 0.5° footprint, never spills into neighbors)
  const clamped = Math.min(3, Math.max(2, count))
  for (let i = 0; i < clamped; i++) {
    const angle = (Math.PI * 2 * i) / clamped + 0.55 + rand() * 0.3
    const dist = i === 0 ? 0 : 0.24 + rand() * 0.24
    const h = i === 0 ? maxH : maxH * (0.45 + rand() * 0.38)
    bars.push({
      dLon: Math.cos(angle) * dist * 1.05,
      dLat: Math.sin(angle) * dist * 0.8,
      h,
      phase: i * 0.1,
    })
  }
  return bars
}

// Build live 3-tier cities (Local Real IP Nodes -> Proxy IP Cities -> Target Website Cities)
const topology = computed<{ cities: RenderCity[]; chains: RouteChain[] }>(() => {
  const realMap = new Map<string, RenderCity>()
  const proxyMap = new Map<string, RenderCity>()
  const targetMap = new Map<string, RenderCity>()

  // 1. Local / Real IP Nodes (Emerald Green — ALWAYS clearly labeled & non-culled!)
  const leaderHost = props.ov?.leader?.host || 'cloud-hk'
  const leaderCity = resolveRealNodeCity(leaderHost, 0)
  realMap.set(leaderCity.id, {
    id: `real:${leaderCity.id}`,
    kind: 'real',
    name: `本地 IP · ${leaderCity.name}`,
    subtitle: `调度节点 · ${leaderHost}`,
    lon: leaderCity.lon,
    lat: leaderCity.lat,
    weight: 8,
    countLabel: 'Leader',
    metricLabel: '实时节点',
    metricValue: `${props.nodes.filter((n) => n.status !== 'offline').length + 1} 在线`,
    labelOffsetX: 54,
    labelOffsetY: 22,
    bars: makeCityBars(101, 5, 48),
  })

  const activeNodes = (props.nodes || []).filter((n) => n.status !== 'offline')
  activeNodes.forEach((n, idx) => {
    const c = resolveRealNodeCity(n.name || n.host_id || n.worker_id, idx + 1)
    const existing = realMap.get(c.id)
    if (existing) {
      existing.weight = Math.min(10, existing.weight + 1.5)
      existing.subtitle = `${existing.subtitle} + ${n.name || n.worker_id}`
    } else {
      const offsetX = c.id === 'sh' ? 68 : c.id === 'bj' ? 18 : -54
      const offsetY = c.id === 'bj' ? -18 : c.id === 'sh' ? -8 : 16
      realMap.set(c.id, {
        id: `real:${c.id}`,
        kind: 'real',
        name: `本地 IP · ${c.name}`,
        subtitle: `执行节点 · ${n.name || n.worker_id}`,
        lon: c.lon,
        lat: c.lat,
        weight: 6 + Math.min(4, Number(n.active_tasks || 1)),
        countLabel: `${n.active_tasks ?? 0}/${n.capacity ?? 4}`,
        metricLabel: '槽位并发',
        metricValue: `${n.active_tasks ?? 0} / ${n.capacity ?? 4}`,
        labelOffsetX: offsetX,
        labelOffsetY: offsetY,
        bars: makeCityBars(200 + idx * 31, 5, 40),
      })
    }
  })

  // 2. Active Proxy IP Egress Cities (Blue — deepened land + surging 3D crystal prisms)
  const leases = props.ov?.proxy?.leases || []
  const brokerLeases = props.ov?.proxy?.broker_leases || []
  const rawEgress: Array<{ egress: string; source: string; hits: number }> = []

  for (const l of leases) {
    rawEgress.push({
      egress: l.egress || `${l.worker_id || 'shared'}-${l.source || 'global'}`,
      source: l.source || 'demo-market',
      hits: Number(l.hits || 2),
    })
  }
  for (const bl of brokerLeases) {
    rawEgress.push({
      egress: bl.egress || bl.lease_id,
      source: bl.supported_sources?.[0] || 'demo-market',
      hits: Math.max(2, bl.hosts?.length || 1),
    })
  }
  if (!rawEgress.length) {
    rawEgress.push(
      { egress: '192.0.2.10', source: 'demo-market', hits: 8 },
      { egress: '192.0.2.11', source: 'demo-exchange', hits: 6 },
      { egress: '192.0.2.12', source: 'demo-market', hits: 5 },
      { egress: '192.0.2.13', source: 'demo-exchange', hits: 7 },
    )
  }

  rawEgress.forEach((item, idx) => {
    const c = resolveProxyCity(item.egress, idx)
    const existing = proxyMap.get(c.id)
    if (existing) {
      existing.weight = Math.min(10, existing.weight + 1.8)
      existing.egressList?.push(item.egress)
      const cnt = existing.egressList?.length || 1
      existing.countLabel = `${cnt} IP`
      existing.metricValue = `${cnt} 活跃代理 IP`
      existing.bars = makeCityBars(400 + idx * 17, Math.min(10, 5 + cnt * 2), 44 + cnt * 9)
    } else {
      proxyMap.set(c.id, {
        id: `proxy:${c.id}`,
        kind: 'proxy',
        name: `代理 · ${c.name}`,
        subtitle: `出口 IP · ${item.egress}`,
        lon: c.lon,
        lat: c.lat,
        weight: Math.min(10, 4.5 + item.hits * 0.5),
        countLabel: '1 IP',
        metricLabel: '代理出口',
        metricValue: '1 活跃代理 IP',
        source: item.source,
        egressList: [item.egress],
        bars: makeCityBars(300 + idx * 43, 6, 52 + (idx % 3) * 10),
      })
    }
  })

  if (proxyMap.size < 4) {
    for (let i = 0; i < PROXY_POOL_CITIES.length && proxyMap.size < 4; i++) {
      const c = PROXY_POOL_CITIES[i]
      if (proxyMap.has(c.id)) continue
      proxyMap.set(c.id, {
        id: `proxy:${c.id}`,
        kind: 'proxy',
        name: `代理 · ${c.name}`,
        subtitle: '备用短效代理节点',
        lon: c.lon,
        lat: c.lat,
        weight: 3.5,
        countLabel: '待命',
        metricLabel: '代理池状态',
        metricValue: '就绪',
        bars: makeCityBars(700 + i * 29, 3, 28),
      })
    }
  }

  // 3. Target Crawl Website Server Cities (Warm Amber)
  const sourceCounts = new Map<string, number>()
  for (const row of props.ov?.stats?.by_source || []) {
    sourceCounts.set(row.source, row.count)
  }
  const sourceKeys = Array.from(
    new Set([...Object.keys(TARGET_SITE_CITIES), ...(props.sources || []).map((s) => s.source)]),
  ).filter((k) => Boolean(TARGET_SITE_CITIES[k]))

  const targetOffsets: Record<string, [number, number]> = {
    'demo-market': [-42, 12],
    'demo-exchange': [34, -4],
  }

  sourceKeys.forEach((key, idx) => {
    const spec = TARGET_SITE_CITIES[key]
    const count = sourceCounts.get(key) || 0
    const compact = count >= 1000 ? `${(count / 1000).toFixed(1)}K` : count ? String(count) : '活跃'
    const [ox, oy] = targetOffsets[key] || [0, 0]
    targetMap.set(key, {
      id: `target:${key}`,
      kind: 'target',
      name: `${spec.siteLabel} · ${spec.name}`,
      subtitle: spec.domain,
      lon: spec.lon,
      lat: spec.lat,
      weight: Math.min(10, 5.5 + Math.log10(count + 10) * 1.4),
      countLabel: compact,
      metricLabel: '在售采集量',
      metricValue: count ? `${count.toLocaleString('zh-CN')} 条` : '实时监听中',
      source: key,
      labelOffsetX: ox,
      labelOffsetY: oy,
      bars: makeCityBars(900 + idx * 53, 7, 56),
    })
  })

  const realList = Array.from(realMap.values())
  const proxyList = Array.from(proxyMap.values())
  const targetList = Array.from(targetMap.values())

  // 4. Two-Hop Routing Chains: Local Real IP -> Proxy IP City -> Target Website City
  const chains: RouteChain[] = []
  proxyList.forEach((proxy, idx) => {
    const real = realList[idx % realList.length]
    const preferredTarget =
      (proxy.source && targetMap.get(proxy.source)) || targetList[idx % targetList.length]
    if (!real || !preferredTarget) return
    chains.push({
      id: `${real.id}->${proxy.id}->${preferredTarget.id}`,
      realId: real.id,
      proxyId: proxy.id,
      targetId: preferredTarget.id,
      source: preferredTarget.source || '',
      speed: 0.28 + (idx % 4) * 0.045,
      phase: (idx * 0.17) % 1,
    })
  })

  return {
    cities: [...realList, ...proxyList, ...targetList],
    chains,
  }
})

const focusedCity = computed(() =>
  focusedId.value ? topology.value.cities.find((c) => c.id === focusedId.value) || null : null,
)

// Camera spring state (clean global sphere with crisp pins -> dramatic isometric 3D tower rise on zoom)
const cam = {
  lon: 113.5,
  lat: 30.5,
  zoom: 1.32,
  tilt: 0.06,
  barGrow: 0.0,
  targetLon: 113.5,
  targetLat: 30.5,
  targetZoom: 1.32,
  targetTilt: 0.06,
  targetBarGrow: 0.0,
  driftPhase: 0,
}

let dragStartX = 0
let dragStartY = 0
let dragStartLon = 113.5
let dragStartLat = 30.5
let dragMoved = false
let userFreeRotated = false

function focusCityById(id: string | null, syncSource = true): void {
  focusedId.value = id
  const city = id ? topology.value.cities.find((c) => c.id === id) || null : null
  if (city) {
    userFreeRotated = false
    // Frame centroid gently between focused city and China center so all connected hops stay visible!
    cam.targetLon = city.lon * 0.48 + 113.5 * 0.52
    cam.targetLat = city.lat * 0.48 + 30.8 * 0.52
    cam.targetZoom = 3.55
    cam.targetTilt = 0.52
    cam.targetBarGrow = 1.0
    if (syncSource && city.kind === 'target' && city.source) {
      emit('update:selectedSource', city.source)
    }
    emit('focus-change', {
      id: city.id,
      kind: city.kind,
      name: city.name,
      subtitle: city.subtitle,
      source: city.source,
      metricLabel: city.metricLabel,
      metricValue: city.metricValue,
    })
  } else {
    cam.targetLon = 113.5
    cam.targetLat = 30.5
    cam.targetZoom = 1.32
    cam.targetTilt = 0.06
    cam.targetBarGrow = 0.0
    if (syncSource && props.selectedSource) {
      emit('update:selectedSource', '')
    }
    emit('focus-change', null)
  }
}

watch(
  () => props.selectedSource,
  (src) => {
    if (!src) {
      if (focusedId.value?.startsWith('target:')) {
        focusCityById(null, false)
      }
      return
    }
    const targetId = `target:${src}`
    if (focusedId.value !== targetId) {
      focusCityById(targetId, false)
    }
  },
)

const DEG = Math.PI / 180

interface ProjPoint {
  x: number
  y: number
  z: number
  visible: boolean
}

let stageW = 1180
let stageH = 500
let sphereR = 260
let centerX = 590
let centerY = 260
const screenPins: Array<{ city: RenderCity; x: number; y: number; r: number }> = []

function project(lonDeg: number, latDeg: number, altitude = 0): ProjPoint {
  const lon = (lonDeg - cam.lon) * DEG
  const lat = latDeg * DEG
  const cLat = cam.lat * DEG

  const cosLat = Math.cos(lat)
  const sinLat = Math.sin(lat)
  const cosLon = Math.cos(lon)
  const sinLon = Math.sin(lon)

  const x3 = cosLat * sinLon
  const y3 = sinLat * Math.cos(cLat) - cosLat * cosLon * Math.sin(cLat)
  const z3 = sinLat * Math.sin(cLat) + cosLat * cosLon * Math.cos(cLat)

  const rad = sphereR * cam.zoom * (1 + altitude)
  const ySquash = 1 - cam.tilt * 0.42
  const liftY = altitude * sphereR * cam.zoom * (0.35 + cam.tilt * 0.85)

  return {
    x: centerX + x3 * rad,
    y: centerY - y3 * rad * ySquash - liftY,
    z: z3,
    visible: z3 > -0.14,
  }
}

function slerpLonLat(a: LonLat, b: LonLat, t: number): LonLat {
  const lon1 = a[0] * DEG
  const lat1 = a[1] * DEG
  const lon2 = b[0] * DEG
  const lat2 = b[1] * DEG
  const x1 = Math.cos(lat1) * Math.cos(lon1)
  const y1 = Math.cos(lat1) * Math.sin(lon1)
  const z1 = Math.sin(lat1)
  const x2 = Math.cos(lat2) * Math.cos(lon2)
  const y2 = Math.cos(lat2) * Math.sin(lon2)
  const z2 = Math.sin(lat2)
  const dot = Math.max(-1, Math.min(1, x1 * x2 + y1 * y2 + z1 * z2))
  const omega = Math.acos(dot)
  if (omega < 0.0001) return a
  const sinO = Math.sin(omega)
  const w1 = Math.sin((1 - t) * omega) / sinO
  const w2 = Math.sin(t * omega) / sinO
  const x = w1 * x1 + w2 * x2
  const y = w1 * y1 + w2 * y2
  const z = w1 * z1 + w2 * z2
  return [Math.atan2(y, x) / DEG, Math.asin(Math.max(-1, Math.min(1, z))) / DEG]
}

function drawPolygon(
  ctx: CanvasRenderingContext2D,
  ring: ReadonlyArray<LonLat>,
  fill: string,
  stroke?: string,
  lineWidth = 1,
): void {
  let started = false
  let visibleCount = 0
  ctx.beginPath()
  for (let i = 0; i < ring.length; i++) {
    const p = project(ring[i][0], ring[i][1])
    if (p.z > -0.08) visibleCount++
    if (!started) {
      ctx.moveTo(p.x, p.y)
      started = true
    } else {
      ctx.lineTo(p.x, p.y)
    }
  }
  if (visibleCount < 2) return
  ctx.closePath()
  ctx.fillStyle = fill
  ctx.fill()
  if (stroke) {
    ctx.strokeStyle = stroke
    ctx.lineWidth = lineWidth
    ctx.stroke()
  }
}

function drawIsometricPrism(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  colors: { top: string; left: string; right: string; shadow: string },
  flash = 0,
): void {
  if (h < 2) return
  const hw = w * 0.5
  const d = w * 0.34

  // Soft diffused crystal contact shadow
  ctx.fillStyle = colors.shadow
  ctx.beginPath()
  ctx.ellipse(x, y + d * 0.4, hw * 1.55, d * 1.0, 0, 0, Math.PI * 2)
  ctx.fill()

  // Left vertical Baccarat glass gradient face
  const leftGrad = ctx.createLinearGradient(x - hw, y - h, x, y + d)
  leftGrad.addColorStop(0, colors.top)
  leftGrad.addColorStop(0.45, colors.left)
  leftGrad.addColorStop(1, colors.right)
  ctx.fillStyle = leftGrad
  ctx.beginPath()
  ctx.moveTo(x - hw, y)
  ctx.lineTo(x, y + d)
  ctx.lineTo(x, y + d - h)
  ctx.lineTo(x - hw, y - h)
  ctx.closePath()
  ctx.fill()

  // Right vertical deep jewel gradient face
  const rightGrad = ctx.createLinearGradient(x, y - h, x + hw, y + d)
  rightGrad.addColorStop(0, colors.left)
  rightGrad.addColorStop(1, colors.right)
  ctx.fillStyle = rightGrad
  ctx.beginPath()
  ctx.moveTo(x + hw, y)
  ctx.lineTo(x, y + d)
  ctx.lineTo(x, y + d - h)
  ctx.lineTo(x + hw, y - h)
  ctx.closePath()
  ctx.fill()

  // Top luminous crown facet
  ctx.fillStyle = flash > 0.15 ? 'rgba(255, 255, 255, 0.98)' : colors.top
  ctx.beginPath()
  ctx.moveTo(x, y - h - d)
  ctx.lineTo(x + hw, y - h)
  ctx.lineTo(x, y - h + d)
  ctx.lineTo(x - hw, y - h)
  ctx.closePath()
  ctx.fill()

  // Razor-sharp glass ridge specular edge
  ctx.strokeStyle = 'rgba(255, 255, 255, 0.58)'
  ctx.lineWidth = 0.75
  ctx.beginPath()
  ctx.moveTo(x - hw, y - h)
  ctx.lineTo(x, y - h + d)
  ctx.lineTo(x + hw, y - h)
  ctx.moveTo(x, y - h + d)
  ctx.lineTo(x, y + d)
  ctx.stroke()
}

// Refined Stripe / Apple-Maps style 3D hairline arc with silky tapered light comet
function drawRichHopArc(
  ctx: CanvasRenderingContext2D,
  from: LonLat,
  to: LonLat,
  progresses: number[],
  colorStart: string,
  colorEnd: string,
  alpha: number,
  isHop2: boolean,
): void {
  const steps = 32
  const pts: ProjPoint[] = []
  const distDeg = Math.hypot(to[0] - from[0], to[1] - from[1])
  const peakAlt = Math.min(0.24, 0.065 + distDeg * 0.0042)

  for (let i = 0; i <= steps; i++) {
    const t = i / steps
    const ll = slerpLonLat(from, to, t)
    const alt = Math.sin(t * Math.PI) * peakAlt
    const p = project(ll[0], ll[1], alt)
    if (!p.visible) return
    pts.push(p)
  }

  const p0 = pts[0]
  const pLast = pts[pts.length - 1]
  const grad = ctx.createLinearGradient(p0.x, p0.y, pLast.x, pLast.y)
  grad.addColorStop(0, colorStart)
  grad.addColorStop(1, colorEnd)

  ctx.save()
  // Ultra-clean solid hairline track (zero chunky dashes or muddy blur bands)
  ctx.globalAlpha = alpha * (cam.barGrow > 0.2 ? 0.36 : 0.24)
  ctx.strokeStyle = grad
  ctx.lineWidth = cam.barGrow > 0.2 ? 1.45 : 1.1
  ctx.lineCap = 'round'
  ctx.beginPath()
  pts.forEach((p, idx) => (idx === 0 ? ctx.moveTo(p.x, p.y) : ctx.lineTo(p.x, p.y)))
  ctx.stroke()

  // Silky single tapered light comet gliding cleanly along the trajectory
  for (const progress of progresses) {
    if (progress < 0 || progress > 1) continue
    const tailLen = 0.32
    const headIdx = Math.min(steps, Math.floor(progress * steps))
    const tailIdx = Math.max(0, Math.floor((progress - tailLen) * steps))
    const head = pts[headIdx]
    const activeColor = isHop2 ? colorEnd : colorStart

    const tailPt = pts[tailIdx]
    const cometGrad = ctx.createLinearGradient(tailPt.x, tailPt.y, head.x, head.y)
    cometGrad.addColorStop(0, 'rgba(255,255,255,0)')
    cometGrad.addColorStop(0.6, activeColor)
    cometGrad.addColorStop(1, '#ffffff')

    ctx.globalAlpha = alpha * 0.92
    ctx.strokeStyle = cometGrad
    ctx.lineWidth = cam.barGrow > 0.2 ? 2.6 : 2.1
    ctx.lineCap = 'round'
    ctx.beginPath()
    for (let i = tailIdx; i <= headIdx; i++) {
      const p = pts[i]
      if (i === tailIdx) ctx.moveTo(p.x, p.y)
      else ctx.lineTo(p.x, p.y)
    }
    ctx.stroke()

    // Crisp minimal glowing tip (no giant neon lollipop)
    const haloR = cam.barGrow > 0.2 ? 6.5 : 5
    const halo = ctx.createRadialGradient(head.x, head.y, 0.5, head.x, head.y, haloR)
    halo.addColorStop(0, '#ffffff')
    halo.addColorStop(0.45, activeColor)
    halo.addColorStop(1, 'rgba(255,255,255,0)')
    ctx.globalAlpha = alpha * 0.85
    ctx.fillStyle = halo
    ctx.beginPath()
    ctx.arc(head.x, head.y, haloR, 0, Math.PI * 2)
    ctx.fill()

    ctx.globalAlpha = alpha
    ctx.fillStyle = '#ffffff'
    ctx.beginPath()
    ctx.arc(head.x, head.y, 2.2, 0, Math.PI * 2)
    ctx.fill()

    // Single subtle arrival ripple on Hop-2 target completion only
    if (isHop2 && progress > 0.86) {
      const rp = (progress - 0.86) / 0.14
      ctx.globalAlpha = alpha * (1 - rp) * 0.55
      ctx.strokeStyle = colorEnd
      ctx.lineWidth = 1.3
      ctx.beginPath()
      ctx.arc(pLast.x, pLast.y, 4 + rp * (cam.barGrow > 0.2 ? 16 : 10), 0, Math.PI * 2)
      ctx.stroke()
    }
  }
  ctx.restore()
}

// Feather-light Apple Maps direct text label for uncluttered Global Mode (zero pill boxes or crossing lines)
function drawDirectMapLabel(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  align: CanvasTextAlign,
  title: string,
  dark: boolean,
): void {
  ctx.save()
  ctx.font = '600 11px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif'
  ctx.textAlign = align
  ctx.textBaseline = 'middle'
  ctx.lineJoin = 'round'
  ctx.lineWidth = 3.5
  ctx.strokeStyle = dark ? 'rgba(19, 23, 32, 0.88)' : 'rgba(242, 246, 252, 0.92)'
  ctx.strokeText(title, x, y)
  ctx.fillStyle = dark ? 'rgba(245, 245, 247, 0.92)' : 'rgba(29, 29, 31, 0.84)'
  ctx.fillText(title, x, y)
  ctx.restore()
}

function drawPillLabel(
  ctx: CanvasRenderingContext2D,
  anchorX: number,
  anchorY: number,
  labelX: number,
  labelY: number,
  dotColor: string,
  title: string,
  badge: string,
  dark: boolean,
  emphasized: boolean,
): void {
  ctx.save()
  ctx.font = emphasized
    ? '600 12px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif'
    : '600 11px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif'
  const tW = ctx.measureText(title).width
  const bW = badge ? ctx.measureText(badge).width + 9 : 0
  const padX = 10
  const w = padX * 2 + 12 + tW + bW
  const h = emphasized ? 26 : 23
  const rx = labelX - w / 2
  const ry = labelY - h / 2

  // Thin crisp color-tinted leader line connecting anchor pin to perimeter pill
  if (Math.hypot(labelX - anchorX, labelY - anchorY) > 16) {
    ctx.save()
    ctx.globalAlpha = emphasized ? 0.65 : 0.38
    ctx.strokeStyle = dotColor
    ctx.lineWidth = emphasized ? 1.4 : 1
    ctx.beginPath()
    ctx.moveTo(anchorX, anchorY)
    ctx.lineTo(labelX, ry + h / 2)
    ctx.stroke()
    ctx.restore()
  }

  ctx.shadowColor = dark ? 'rgba(0,0,0,0.48)' : 'rgba(15,23,42,0.13)'
  ctx.shadowBlur = emphasized ? 16 : 9
  ctx.shadowOffsetY = 3
  ctx.fillStyle = dark
    ? emphasized
      ? 'rgba(38, 42, 52, 0.96)'
      : 'rgba(26, 29, 36, 0.88)'
    : emphasized
      ? 'rgba(255, 255, 255, 0.98)'
      : 'rgba(255, 255, 255, 0.92)'
  ctx.beginPath()
  ctx.roundRect(rx, ry, w, h, h / 2)
  ctx.fill()

  ctx.shadowBlur = 0
  ctx.shadowOffsetY = 0
  ctx.strokeStyle = emphasized
    ? dotColor
    : dark
      ? 'rgba(255,255,255,0.16)'
      : 'rgba(15,23,42,0.1)'
  ctx.lineWidth = emphasized ? 1.5 : 0.9
  ctx.stroke()

  ctx.fillStyle = dotColor
  ctx.beginPath()
  ctx.arc(rx + padX + 3, ry + h / 2, 3.4, 0, Math.PI * 2)
  ctx.fill()

  ctx.fillStyle = dark ? '#f5f5f7' : '#1d1d1f'
  ctx.textBaseline = 'middle'
  ctx.fillText(title, rx + padX + 12, ry + h / 2 + 0.5)

  if (badge) {
    ctx.fillStyle = dotColor
    ctx.font = '700 10px ui-monospace, SFMono-Regular, monospace'
    ctx.fillText(badge, rx + padX + 12 + tW + 7, ry + h / 2 + 0.5)
  }
  ctx.restore()
}

let rafId = 0
let lastTs = 0
let ro: ResizeObserver | null = null

function render(now: number): void {
  rafId = requestAnimationFrame(render)
  const canvas = canvasRef.value
  if (!canvas) return
  const ctx = canvas.getContext('2d')
  if (!ctx) return

  const dt = Math.min(0.05, Math.max(0.001, (now - (lastTs || now)) / 1000))
  lastTs = now
  const reducedMotion = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches

  if (!focusedId.value && !isDragging.value && !userFreeRotated && !reducedMotion) {
    cam.driftPhase += dt * 0.24
    cam.targetLon = 112.5 + Math.sin(cam.driftPhase) * 14
    cam.targetLat = 29 + Math.cos(cam.driftPhase * 0.7) * 3.5
  }

  const easeK = reducedMotion ? 1 : Math.min(1, dt * 6.0)
  cam.lon += (cam.targetLon - cam.lon) * easeK
  cam.lat += (cam.targetLat - cam.lat) * easeK
  cam.zoom += (cam.targetZoom - cam.zoom) * easeK
  cam.tilt += (cam.targetTilt - cam.tilt) * easeK
  cam.barGrow += (cam.targetBarGrow - cam.barGrow) * Math.min(1, dt * 4.8)

  const dark = app.theme === 'dark'
  const dpr = Math.min(2, window.devicePixelRatio || 1)
  if (canvas.width !== Math.round(stageW * dpr) || canvas.height !== Math.round(stageH * dpr)) {
    canvas.width = Math.round(stageW * dpr)
    canvas.height = Math.round(stageH * dpr)
  }

  ctx.save()
  ctx.scale(dpr, dpr)
  ctx.clearRect(0, 0, stageW, stageH)

  // Full intact centerpiece globe radius (no flat top/bottom clipping in global view)
  sphereR = Math.min(stageW * 0.42, stageH * 0.475)
  centerX = stageW * 0.51
  centerY = stageH * (0.5 + cam.tilt * 0.16)

  // 1. Ocean Sphere, Floating Ground Shadow & Atmospheric Fresnel Rim Lighting
  const sphereAlpha = Math.max(0.18, 1 - cam.tilt * 0.85)
  ctx.save()
  const visualR = sphereR * cam.zoom

  // Warm atmospheric Fresnel outer aura
  if (cam.zoom < 1.85) {
    const aura = ctx.createRadialGradient(
      centerX,
      centerY,
      visualR * 0.88,
      centerX,
      centerY,
      visualR * 1.12,
    )
    if (dark) {
      aura.addColorStop(0, 'rgba(249, 115, 22, 0.14)')
      aura.addColorStop(0.55, 'rgba(244, 63, 94, 0.06)')
      aura.addColorStop(1, 'rgba(0, 0, 0, 0)')
    } else {
      aura.addColorStop(0, 'rgba(249, 115, 22, 0.1)')
      aura.addColorStop(0.55, 'rgba(245, 158, 11, 0.045)')
      aura.addColorStop(1, 'rgba(255, 255, 255, 0)')
    }
    ctx.fillStyle = aura
    ctx.beginPath()
    ctx.arc(centerX, centerY, visualR * 1.12, 0, Math.PI * 2)
    ctx.fill()
  }

  ctx.beginPath()
  ctx.arc(centerX, centerY, visualR, 0, Math.PI * 2)
  const oceanGrad = ctx.createRadialGradient(
    centerX - visualR * 0.3,
    centerY - visualR * 0.34,
    visualR * 0.06,
    centerX,
    centerY,
    visualR,
  )
  if (dark) {
    oceanGrad.addColorStop(0, '#2a211c')
    oceanGrad.addColorStop(0.68, '#17120f')
    oceanGrad.addColorStop(1, '#0c0908')
  } else {
    oceanGrad.addColorStop(0, '#ffffff')
    oceanGrad.addColorStop(0.58, '#f8f2e8')
    oceanGrad.addColorStop(0.88, '#efe4d4')
    oceanGrad.addColorStop(1, '#e5d4c0')
  }
  ctx.fillStyle = oceanGrad
  ctx.globalAlpha = sphereAlpha
  ctx.fill()

  ctx.strokeStyle = dark ? 'rgba(251, 191, 36, 0.18)' : 'rgba(180, 108, 48, 0.14)'
  ctx.lineWidth = 1.2
  ctx.stroke()
  ctx.restore()

  ctx.save()
  if (cam.zoom < 1.85) {
    ctx.beginPath()
    ctx.arc(centerX, centerY, visualR + 2, 0, Math.PI * 2)
    ctx.clip()
  }

  // 2. Crisp Lat/Lon Graticule
  ctx.save()
  ctx.strokeStyle = dark ? 'rgba(255, 240, 224, 0.042)' : 'rgba(68, 48, 34, 0.045)'
  ctx.lineWidth = 0.85
  for (let lat = -60; lat <= 60; lat += 20) {
    ctx.beginPath()
    let open = false
    for (let lon = -180; lon <= 180; lon += 6) {
      const p = project(lon, lat)
      if (p.z > 0) {
        if (!open) {
          ctx.moveTo(p.x, p.y)
          open = true
        } else {
          ctx.lineTo(p.x, p.y)
        }
      } else {
        open = false
      }
    }
    ctx.stroke()
  }
  for (let lon = -180; lon < 180; lon += 20) {
    ctx.beginPath()
    let open = false
    for (let lat = -80; lat <= 80; lat += 6) {
      const p = project(lon, lat)
      if (p.z > 0) {
        if (!open) {
          ctx.moveTo(p.x, p.y)
          open = true
        } else {
          ctx.lineTo(p.x, p.y)
        }
      } else {
        open = false
      }
    }
    ctx.stroke()
  }
  ctx.restore()

  // 3. World Landmasses + Deepened Warm Terracotta-Rose China Active Region
  const landFill = dark ? '#2d2520' : '#e8dfd2'
  const landStroke = dark ? 'rgba(255, 240, 224, 0.1)' : 'rgba(68, 48, 34, 0.09)'
  for (const poly of WORLD_POLYGONS) {
    drawPolygon(ctx, poly, landFill, landStroke, 0.9)
  }
  // Multi-stop directional warm silk gradient for active China silhouette
  const cnGrad = ctx.createLinearGradient(
    centerX - sphereR * 0.6,
    centerY - sphereR * 0.5,
    centerX + sphereR * 0.6,
    centerY + sphereR * 0.5,
  )
  if (dark) {
    cnGrad.addColorStop(0, 'rgba(245, 158, 11, 0.28)')
    cnGrad.addColorStop(0.5, 'rgba(234, 88, 12, 0.32)')
    cnGrad.addColorStop(1, 'rgba(225, 29, 72, 0.34)')
  } else {
    cnGrad.addColorStop(0, 'rgba(251, 191, 36, 0.24)')
    cnGrad.addColorStop(0.5, 'rgba(249, 115, 22, 0.22)')
    cnGrad.addColorStop(1, 'rgba(244, 63, 94, 0.24)')
  }
  drawPolygon(
    ctx,
    CHINA_HIGHLIGHT_POLYGON,
    cnGrad as unknown as string,
    dark ? 'rgba(251, 191, 36, 0.45)' : 'rgba(225, 73, 56, 0.36)',
    1.2,
  )

  // 4. Deepened City Ground Zones (active proxy cities darken visibly!)
  const { cities, chains } = topology.value
  const cityById = new Map(cities.map((c) => [c.id, c]))
  const activeFocus = focusedId.value || hoveredId.value

  // Track proxy relay surge energy per city when Hop-1 packets arrive
  const timeSec = now * 0.001
  const proxyFlashMap = new Map<string, number>()
  for (const chain of chains) {
    const cycle = (timeSec * chain.speed + chain.phase) % 1
    if (cycle >= 0.42 && cycle <= 0.6) {
      const intensity = 1 - Math.abs(cycle - 0.51) / 0.09
      proxyFlashMap.set(chain.proxyId, Math.max(proxyFlashMap.get(chain.proxyId) || 0, intensity))
    }
  }

  // Compute active focus relevance set once per frame
  const relevantCityIds = new Set<string>()
  if (activeFocus) {
    relevantCityIds.add(activeFocus)
    for (const ch of chains) {
      if (
        ch.realId === activeFocus ||
        ch.proxyId === activeFocus ||
        ch.targetId === activeFocus
      ) {
        relevantCityIds.add(ch.realId)
        relevantCityIds.add(ch.proxyId)
        relevantCityIds.add(ch.targetId)
      }
    }
  } else {
    for (const city of cities) relevantCityIds.add(city.id)
  }

  // 4. Subtle city ground footprints (tight & restrained in global mode, architectural base in zoom)
  for (const city of cities) {
    const p = project(city.lon, city.lat)
    if (!p.visible) continue
    const isRel = relevantCityIds.has(city.id)
    if (!isRel && activeFocus) continue
    const isSel = activeFocus === city.id
    const flash = proxyFlashMap.get(city.id) || 0
    const isZoomed = cam.barGrow > 0.15
    const baseRad = isZoomed
      ? (14 + city.weight * 1.4) * (0.7 + Math.min(2.4, cam.zoom) * 0.22)
      : 10 + city.weight * 0.45
    const g = ctx.createRadialGradient(p.x, p.y, 1, p.x, p.y, baseRad)
    if (city.kind === 'proxy') {
      const a = Math.min(
        0.52,
        (isZoomed ? (isSel ? 0.44 : 0.24) : 0.18) + flash * 0.18,
      )
      g.addColorStop(0, dark ? `rgba(251, 113, 133, ${a})` : `rgba(244, 63, 94, ${a})`)
      g.addColorStop(1, 'rgba(244, 63, 94, 0)')
    } else if (city.kind === 'real') {
      const a = isZoomed ? (isSel ? 0.42 : 0.26) : 0.2
      g.addColorStop(0, `rgba(16, 185, 129, ${a})`)
      g.addColorStop(1, 'rgba(16, 185, 129, 0)')
    } else {
      const a = isZoomed ? (isSel ? 0.42 : 0.24) : 0.18
      g.addColorStop(0, `rgba(245, 158, 11, ${a})`)
      g.addColorStop(1, 'rgba(245, 158, 11, 0)')
    }
    ctx.fillStyle = g
    ctx.beginPath()
    ctx.ellipse(p.x, p.y, baseRad, baseRad * (1 - cam.tilt * 0.35), 0, 0, Math.PI * 2)
    ctx.fill()
  }

  ctx.restore()

  // 5. 3D Isometric Translucent Crystal Spires (RISE cleanly on zoom, ONLY for active route!)
  interface PrismDraw {
    x: number
    y: number
    w: number
    h: number
    kind: RenderCity['kind']
    flash: number
  }
  const prisms: PrismDraw[] = []

  if (cam.barGrow > 0.03) {
    for (const city of cities) {
      if (!relevantCityIds.has(city.id)) continue
      const flash = proxyFlashMap.get(city.id) || 0

      for (const b of city.bars) {
        const p = project(city.lon + b.dLon, city.lat + b.dLat)
        if (!p.visible) continue
        const grow = Math.max(0, Math.min(1, (cam.barGrow - b.phase * 0.24) * 1.18))
        const surge = city.kind === 'proxy' ? 1 + flash * 0.22 : 1
        const heightPx = b.h * grow * surge * (0.45 + Math.min(3.4, cam.zoom) * 0.32)
        const widthPx = (5.2 + Math.min(3.4, cam.zoom) * 1.9) * (city.kind === 'proxy' ? 1.05 : 0.92)
        prisms.push({
          x: p.x,
          y: p.y,
          w: widthPx,
          h: heightPx,
          kind: city.kind,
          flash,
        })
      }
    }

    prisms.sort((a, b) => a.y - b.y)
    for (const pr of prisms) {
      ctx.save()
      const colors =
        pr.kind === 'proxy'
          ? {
              top: dark ? 'rgba(254, 205, 211, 0.95)' : 'rgba(253, 164, 175, 0.96)',
              left: dark ? 'rgba(251, 113, 133, 0.78)' : 'rgba(244, 63, 94, 0.8)',
              right: dark ? 'rgba(225, 29, 72, 0.88)' : 'rgba(190, 18, 60, 0.88)',
              shadow: dark ? 'rgba(0, 0, 0, 0.36)' : 'rgba(225, 29, 72, 0.16)',
            }
          : pr.kind === 'real'
            ? {
                top: 'rgba(167, 243, 208, 0.96)',
                left: 'rgba(16, 185, 129, 0.82)',
                right: 'rgba(5, 150, 105, 0.9)',
                shadow: 'rgba(16, 185, 129, 0.18)',
              }
            : {
                top: 'rgba(254, 240, 138, 0.96)',
                left: 'rgba(245, 158, 11, 0.84)',
                right: 'rgba(217, 119, 6, 0.9)',
                shadow: 'rgba(245, 158, 11, 0.18)',
              }
      drawIsometricPrism(ctx, pr.x, pr.y, pr.w, pr.h, colors, pr.flash)
      ctx.restore()
    }
  }

  // 6. Calm, legible Two-Hop Animated Task Flow Arcs (1 silky comet per route, zero neon confetti!)
  const renderChains = activeFocus ? chains : chains.slice(0, 4)
  for (const chain of renderChains) {
    const real = cityById.get(chain.realId)
    const proxy = cityById.get(chain.proxyId)
    const target = cityById.get(chain.targetId)
    if (!real || !proxy || !target) continue

    const isRelevant =
      !activeFocus ||
      activeFocus === chain.realId ||
      activeFocus === chain.proxyId ||
      activeFocus === chain.targetId
    if (!isRelevant && activeFocus) continue
    const alpha = isRelevant ? 1 : 0.12

    const cycle = (timeSec * chain.speed * 0.82 + chain.phase) % 1
    // Single silky comet per hop so user can effortlessly trace Real IP -> Proxy -> Target
    const hop1List = [cycle < 0.48 ? cycle / 0.48 : -1]
    const hop2List = [cycle >= 0.46 && cycle <= 0.96 ? (cycle - 0.46) / 0.5 : -1]

    drawRichHopArc(
      ctx,
      [real.lon, real.lat],
      [proxy.lon, proxy.lat],
      hop1List,
      '#10b981',
      '#f43f5e',
      alpha,
      false,
    )
    drawRichHopArc(
      ctx,
      [proxy.lon, proxy.lat],
      [target.lon, target.lat],
      hop2List,
      '#fb7185',
      '#f59e0b',
      alpha,
      true,
    )
  }

  // 7. Precision City Pins & Clean Mode-Aware Typography
  screenPins.length = 0
  const activeObstacles: Array<{ x: number; y: number; r: number }> = []
  let centroidX = 0
  let centroidY = 0
  let centroidN = 0

  const visibleCities: Array<{
    city: RenderCity
    px: number
    py: number
    isRel: boolean
    emph: boolean
    color: string
  }> = []

  for (const city of cities) {
    const p = project(city.lon, city.lat)
    if (!p.visible) continue
    const isRel = relevantCityIds.has(city.id)
    const color =
      city.kind === 'real' ? '#10b981' : city.kind === 'proxy' ? '#f43f5e' : '#f59e0b'
    const emph = focusedId.value === city.id || hoveredId.value === city.id

    visibleCities.push({ city, px: p.x, py: p.y, isRel, emph, color })
    screenPins.push({ city, x: p.x, y: p.y, r: emph ? 22 : 16 })

    if (isRel) {
      centroidX += p.x
      centroidY += p.y
      centroidN++
      activeObstacles.push({ x: p.x, y: p.y, r: cam.barGrow > 0.2 ? 32 : 14 })
    }

    // Subtle pulse ONLY on actively hovered or focused city (no cluttered sonar rings everywhere!)
    if (emph) {
      const pulse = (timeSec * 0.85) % 1
      ctx.save()
      ctx.strokeStyle = color
      ctx.globalAlpha = (1 - pulse) * 0.55
      ctx.lineWidth = 1.4
      ctx.beginPath()
      ctx.arc(p.x, p.y, 5 + pulse * 14, 0, Math.PI * 2)
      ctx.stroke()
      ctx.restore()
    }

    // Minimalist Apple Maps precision dot
    ctx.save()
    if (!isRel) ctx.globalAlpha = 0.24
    if (city.kind === 'real') {
      ctx.fillStyle = color
      ctx.beginPath()
      ctx.arc(p.x, p.y, emph ? 6 : 4.4, 0, Math.PI * 2)
      ctx.fill()
      ctx.strokeStyle = '#ffffff'
      ctx.lineWidth = 1.6
      ctx.stroke()
    } else {
      ctx.fillStyle = '#ffffff'
      ctx.beginPath()
      ctx.arc(p.x, p.y, emph ? 5.2 : isRel ? 3.8 : 2.8, 0, Math.PI * 2)
      ctx.fill()
      ctx.strokeStyle = color
      ctx.lineWidth = emph ? 2.4 : 1.9
      ctx.stroke()
    }
    ctx.restore()
  }

  if (centroidN > 0) {
    centroidX /= centroidN
    centroidY /= centroidN
  } else {
    centroidX = centerX
    centroidY = centerY
  }

  // GLOBAL MODE: Feather-light direct map labels on the 4 cardinal anchors (zero pill clutter / crossing lines)
  // Hovering any pin shows its rich glass pill immediately!
  if (!activeFocus) {
    const directAnchors: Record<string, { dx: number; dy: number; align: CanvasTextAlign; short: string }> = {
      'real:bj': { dx: 0, dy: -16, align: 'center', short: '本地 · 北京' },
      'real:sh': { dx: 14, dy: 0, align: 'left', short: '本地 · 上海' },
      'real:hk': { dx: 0, dy: 16, align: 'center', short: '本地 · 香港' },
      'target:demo-market': { dx: -14, dy: 0, align: 'right', short: 'Demo Market · SG' },
    }
    for (const vc of visibleCities) {
      if (vc.emph) continue
      const spec = directAnchors[vc.city.id]
      if (!spec) continue
      drawDirectMapLabel(
        ctx,
        vc.px + spec.dx,
        vc.py + spec.dy,
        spec.align,
        spec.short,
        dark,
      )
    }
    // Elevate glass pill for hovered city only in Global Mode
    const hov = visibleCities.find((vc) => vc.emph)
    if (hov) {
      drawPillLabel(
        ctx,
        hov.px,
        hov.py,
        hov.px,
        hov.py - 28,
        hov.color,
        hov.city.name,
        hov.city.countLabel,
        dark,
        true,
      )
    }
  } else {
    // ZOOMED MODE: Crisp non-overlapping perimeter glass pills ONLY for the active focused route!
    interface LabelBox {
      city: RenderCity
      ax: number
      ay: number
      x: number
      y: number
      w: number
      h: number
      color: string
      emph: boolean
      priority: number
    }
    const boxes: LabelBox[] = []

    for (const vc of visibleCities) {
      if (!vc.isRel && !vc.emph) continue

      ctx.save()
      ctx.font = vc.emph
        ? '600 12px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif'
        : '600 11px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif'
      const tW = ctx.measureText(vc.city.name).width
      const bW = vc.city.countLabel ? ctx.measureText(vc.city.countLabel).width + 9 : 0
      const w = 20 + 12 + tW + bW
      const h = vc.emph ? 26 : 23
      ctx.restore()

      let dx = vc.px - centroidX
      let dy = vc.py - centroidY
      const d = Math.hypot(dx, dy)
      if (d < 8) {
        dx = vc.city.kind === 'proxy' ? 0 : vc.city.kind === 'real' ? 1 : -1
        dy = -1
      } else {
        dx /= d
        dy /= d
      }

      const pushDist = vc.city.kind === 'proxy' ? 74 : 88
      boxes.push({
        city: vc.city,
        ax: vc.px,
        ay: vc.py,
        x: vc.px + dx * (pushDist + w * 0.24),
        y: vc.py + dy * (pushDist * 0.72) - 22 * (dy < 0.2 ? 1 : 0),
        w,
        h,
        color: vc.color,
        emph: vc.emph,
        priority: vc.emph ? 100 : vc.city.kind === 'real' ? 85 : vc.city.kind === 'target' ? 65 : 50,
      })
    }

    boxes.sort((a, b) => b.priority - a.priority || b.city.weight - a.city.weight)
    const activeBoxes = boxes.slice(0, 7)

    const padLeft = 18
    const padRight = stageW - 18
    const padTop = 76
    const padBottom = stageH - 64

    for (let iter = 0; iter < 14; iter++) {
      for (let i = 0; i < activeBoxes.length; i++) {
        for (let j = i + 1; j < activeBoxes.length; j++) {
          const a = activeBoxes[i]
          const b = activeBoxes[j]
          const overlapX = (a.w + b.w) * 0.5 + 12 - Math.abs(a.x - b.x)
          const overlapY = (a.h + b.h) * 0.5 + 8 - Math.abs(a.y - b.y)
          if (overlapX > 0 && overlapY > 0) {
            if (overlapY <= overlapX) {
              const dir = a.y <= b.y ? -1 : 1
              a.y += dir * overlapY * 0.52
              b.y -= dir * overlapY * 0.52
            } else {
              const dir = a.x <= b.x ? -1 : 1
              a.x += dir * overlapX * 0.52
              b.x -= dir * overlapX * 0.52
            }
          }
        }
      }
      for (const box of activeBoxes) {
        for (const obs of activeObstacles) {
          const overlapX = box.w * 0.5 + obs.r - Math.abs(box.x - obs.x)
          const overlapY = box.h * 0.5 + obs.r - Math.abs(box.y - obs.y)
          if (overlapX > 0 && overlapY > 0) {
            const vx = box.x - obs.x
            const vy = box.y - obs.y
            const vd = Math.hypot(vx, vy) || 1
            box.x += (vx / vd) * Math.min(overlapX, 14) * 0.45
            box.y += (vy / vd) * Math.min(overlapY, 14) * 0.45
          }
        }
        box.x = Math.max(padLeft + box.w * 0.5, Math.min(padRight - box.w * 0.5, box.x))
        box.y = Math.max(padTop + box.h * 0.5, Math.min(padBottom - box.h * 0.5, box.y))
        if (box.x - box.w * 0.5 < 245 && box.y - box.h * 0.5 < 118) {
          box.y = 118 + box.h * 0.5
        }
      }
    }

    for (const box of activeBoxes) {
      drawPillLabel(
        ctx,
        box.ax,
        box.ay,
        box.x,
        box.y,
        box.color,
        box.city.name,
        box.city.countLabel,
        dark,
        box.emph,
      )
    }
  }

  ctx.restore()
}

function hitTest(clientX: number, clientY: number): RenderCity | null {
  const canvas = canvasRef.value
  if (!canvas) return null
  const rect = canvas.getBoundingClientRect()
  const mx = clientX - rect.left
  const my = clientY - rect.top
  let best: RenderCity | null = null
  let bestDist = 28
  for (const pin of screenPins) {
    const d = Math.hypot(mx - pin.x, my - pin.y)
    if (d < bestDist) {
      bestDist = d
      best = pin.city
    }
  }
  return best
}

function onPointerDown(e: PointerEvent): void {
  isDragging.value = true
  dragMoved = false
  dragStartX = e.clientX
  dragStartY = e.clientY
  dragStartLon = cam.targetLon
  dragStartLat = cam.targetLat
  ;(e.currentTarget as HTMLElement)?.setPointerCapture?.(e.pointerId)
}

function onPointerMove(e: PointerEvent): void {
  if (isDragging.value) {
    const dx = e.clientX - dragStartX
    const dy = e.clientY - dragStartY
    if (Math.hypot(dx, dy) > 4) {
      dragMoved = true
      userFreeRotated = true
    }
    const sens = 0.3 / cam.zoom
    cam.targetLon = dragStartLon - dx * sens
    cam.targetLat = Math.max(-55, Math.min(65, dragStartLat + dy * sens))
    return
  }
  const hit = hitTest(e.clientX, e.clientY)
  hoveredId.value = hit?.id || null
}

function onPointerUp(e: PointerEvent): void {
  isDragging.value = false
  if (dragMoved) return
  const hit = hitTest(e.clientX, e.clientY)
  if (hit) {
    focusCityById(focusedId.value === hit.id ? null : hit.id)
  } else if (focusedId.value) {
    focusCityById(null)
  }
}

function onPointerLeave(): void {
  isDragging.value = false
  hoveredId.value = null
}

function updateSize(): void {
  const el = wrapRef.value
  if (!el) return
  stageW = Math.max(320, el.clientWidth)
  stageH = Math.max(320, el.clientHeight)
}

onMounted(() => {
  updateSize()
  if (wrapRef.value && typeof ResizeObserver !== 'undefined') {
    ro = new ResizeObserver(updateSize)
    ro.observe(wrapRef.value)
  }
  if (props.selectedSource) {
    focusCityById(`target:${props.selectedSource}`, false)
  }
  rafId = requestAnimationFrame(render)
})

onUnmounted(() => {
  cancelAnimationFrame(rafId)
  ro?.disconnect()
  ro = null
})
</script>

<template>
  <div
    ref="wrapRef"
    class="globe-stage"
    :class="{ zoomed: Boolean(focusedId), grabbing: isDragging, pointing: Boolean(hoveredId) }"
  >
    <canvas
      ref="canvasRef"
      class="globe-canvas"
      @pointerdown="onPointerDown"
      @pointermove="onPointerMove"
      @pointerup="onPointerUp"
      @pointerleave="onPointerLeave"
    />

    <!-- Top-right floating reset pill when zoomed in -->
    <Transition name="popover-spring">
      <div v-if="focusedCity" class="focus-hud liquid-glass">
        <span class="focus-dot" :class="`kind-${focusedCity.kind}`" />
        <div class="focus-meta">
          <strong>{{ focusedCity.name }}</strong>
          <span class="faint mono">{{ focusedCity.subtitle }} · {{ focusedCity.metricValue }}</span>
        </div>
        <button type="button" class="reset-cam-btn" @click.stop="focusCityById(null)">
          全局视角
        </button>
      </div>
    </Transition>

    <!-- Bottom-left minimal Liquid Glass 3-hop Legend -->
    <div class="globe-legend liquid-glass">
      <span class="leg-item"><i class="leg-dot real" />本地真实 IP</span>
      <span class="leg-arrow">→</span>
      <span class="leg-item"><i class="leg-dot proxy" />代理 IP 城市</span>
      <span class="leg-arrow">→</span>
      <span class="leg-item"><i class="leg-dot target" />目标网站城市</span>
    </div>

    <!-- Bottom-right quick focus pills (both Local Nodes & Target Sites) -->
    <div class="quick-cities">
      <button
        v-for="city in topology.cities.filter((c) => c.kind === 'target')"
        :key="city.id"
        type="button"
        class="city-pill liquid-glass"
        :class="{ active: focusedId === city.id }"
        :data-health="sourceHealthOf(city.source)"
        :title="sourceHealthTitle(city.source)"
        @click="focusCityById(focusedId === city.id ? null : city.id)"
      >
        <i
          class="leg-dot target"
          :class="focusedId === city.id ? '' : `health-${sourceHealthOf(city.source)}`"
        />
        <span>{{ mappings.sourceName(city.source || '') }}</span>
      </button>
    </div>
  </div>
</template>

<style scoped>
.globe-stage {
  position: relative;
  width: 100%;
  height: 530px;
  border-radius: var(--radius-xl);
  overflow: hidden;
  user-select: none;
  touch-action: none;
  cursor: grab;
  transition: height 500ms var(--spring-fluid);
}
.globe-stage.zoomed {
  height: 570px;
}
.globe-stage.grabbing {
  cursor: grabbing;
}
.globe-stage.pointing {
  cursor: pointer;
}
@media (max-width: 720px) {
  .globe-stage {
    height: 350px;
  }
  .globe-stage.zoomed {
    height: 400px;
  }
}

.globe-canvas {
  display: block;
  width: 100%;
  height: 100%;
}

.focus-hud {
  position: absolute;
  top: 14px;
  right: 14px;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 7px 8px 7px 13px;
  border-radius: var(--radius-pill);
  z-index: 2;
  max-width: calc(100% - 28px);
}
.focus-dot {
  width: 9px;
  height: 9px;
  border-radius: 50%;
  flex: none;
}
.focus-dot.kind-real {
  background: var(--green-fill);
}
.focus-dot.kind-proxy {
  background: var(--accent);
}
.focus-dot.kind-target {
  background: var(--orange-fill);
}
.focus-meta {
  display: flex;
  flex-direction: column;
  line-height: 1.2;
  min-width: 0;
}
.focus-meta strong {
  font-size: 12.5px;
  font-weight: 600;
  color: var(--text);
}
.focus-meta span {
  font-size: 11px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.reset-cam-btn {
  height: 28px;
  padding: 0 11px;
  border: none;
  border-radius: var(--radius-pill);
  background: var(--text);
  color: var(--surface);
  font-size: 11.5px;
  font-weight: 600;
  cursor: pointer;
  flex: none;
  transition: transform 140ms var(--spring-press);
}
.reset-cam-btn:active {
  transform: scale(0.95);
}

.globe-legend {
  position: absolute;
  left: 14px;
  bottom: 14px;
  display: inline-flex;
  align-items: center;
  gap: 8px;
  padding: 6px 13px;
  border-radius: var(--radius-pill);
  font-size: 11.5px;
  font-weight: 500;
  color: var(--text);
  z-index: 2;
  pointer-events: none;
}
@media (max-width: 680px) {
  .globe-legend {
    font-size: 10.5px;
    padding: 5px 10px;
    gap: 5px;
  }
}
.leg-item {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  white-space: nowrap;
}
.leg-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  flex: none;
}
.leg-dot.real {
  background: var(--green-fill);
}
.leg-dot.proxy {
  background: var(--accent);
}
.leg-dot.target {
  background: var(--orange-fill);
}
.leg-dot.target.health-healthy {
  background: var(--green-fill);
}
.leg-dot.target.health-degraded {
  background: var(--orange-fill);
}
.leg-dot.target.health-broken {
  background: var(--red-fill);
  box-shadow: 0 0 0 3px var(--red-soft);
}
.leg-dot.target.health-disabled {
  background: var(--faint);
}
.leg-dot.target.health-unknown {
  background: var(--orange-fill);
  opacity: 0.45;
}
.leg-arrow {
  color: var(--faint);
  font-size: 11px;
}

.quick-cities {
  position: absolute;
  right: 14px;
  bottom: 14px;
  display: flex;
  align-items: center;
  gap: 6px;
  z-index: 2;
}
@media (max-width: 760px) {
  .quick-cities {
    display: none;
  }
}
.city-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 28px;
  padding: 0 11px;
  border-radius: var(--radius-pill);
  font-size: 11.5px;
  font-weight: 500;
  color: var(--text);
  cursor: pointer;
  transition: transform 150ms var(--spring-press), background-color 160ms var(--ease),
    color 160ms var(--ease);
}
.city-pill:hover {
  transform: translateY(-1px);
}
.city-pill:active {
  transform: scale(0.95);
}
.city-pill.active {
  background: var(--grad-brand);
  color: #ffffff;
  border-color: transparent;
  box-shadow: 0 4px 14px rgba(232, 76, 61, 0.3);
}
.city-pill.active .leg-dot {
  background: #ffffff;
}
</style>
