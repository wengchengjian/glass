import type { UserRole, WorkerNode } from '@/types/api'

export const ROLE_BADGE_TEXT: Record<UserRole, string> = {
  admin: 'ADMIN',
  tenant: 'TENANT',
  vip: 'VIP',
  member: 'MEMBER',
}

export const UPDATE_PHASE_TEXT: Record<string, string> = {
  notified: '已下发',
  draining: '暂停接单·排空任务',
  applying: '下载验签·重载中',
  reconnecting: '软重启重连中',
  restarting: '进程重启中',
}

export function fmtMoney(v: number | null | undefined): string {
  if (v == null || Number.isNaN(Number(v))) return '—'
  return '¥' + Math.round(Number(v)).toLocaleString('zh-CN')
}

/**
 * SQLite timestamps are stored as UTC without a zone (`YYYY-MM-DD HH:MM:SS`).
 * Render them in China Standard Time (UTC+8) so every dashboard view shows the
 * same wall clock regardless of the browser's own timezone.
 */
export function fmtUtcCst(
  value: string | null | undefined,
  opts: { date?: boolean; seconds?: boolean; year?: boolean } = {},
): string {
  const text = (value || '').trim()
  if (!text) return '—'
  const {
    date: withDate = true,
    seconds: withSeconds = true,
    year: withYear = false,
  } = opts
  const match =
    /^(\d{4})-(\d{2})-(\d{2})[ T](\d{2}):(\d{2})(?::(\d{2}))?$/.exec(text)
  const parsed = match
    ? new Date(
        Date.UTC(
          Number(match[1]),
          Number(match[2]) - 1,
          Number(match[3]),
          Number(match[4]),
          Number(match[5]),
          Number(match[6] ?? 0),
        ),
      )
    : new Date(text)
  if (Number.isNaN(parsed.getTime())) return text
  const shifted = new Date(parsed.getTime() + 8 * 3600 * 1000)
  const pad = (n: number) => String(n).padStart(2, '0')
  const time = withSeconds
    ? `${pad(shifted.getUTCHours())}:${pad(shifted.getUTCMinutes())}:${pad(shifted.getUTCSeconds())}`
    : `${pad(shifted.getUTCHours())}:${pad(shifted.getUTCMinutes())}`
  if (!withDate) return time
  const day = `${pad(shifted.getUTCMonth() + 1)}-${pad(shifted.getUTCDate())} ${time}`
  return withYear ? `${shifted.getUTCFullYear()}-${day}` : day
}

export function fmtSignedMoney(v: number | null | undefined): string {
  const n = Math.round(Number(v || 0))
  if (n > 0) return '+¥' + n.toLocaleString('zh-CN')
  if (n < 0) return '-¥' + Math.abs(n).toLocaleString('zh-CN')
  return '¥0'
}

export function fmtSize(bytes: number): string {
  if (bytes >= 1024 ** 4) return (bytes / 1024 ** 4).toFixed(2) + ' TB'
  if (bytes >= 1024 ** 3) return (bytes / 1024 ** 3).toFixed(2) + ' GB'
  if (bytes >= 1024 ** 2) return (bytes / 1024 ** 2).toFixed(1) + ' MB'
  return Math.max(1, Math.round(bytes / 1024)) + ' KB'
}

export function computedTier(value: number): 'red' | 'orange' | 'green' | 'gray' {
  if (!Number.isFinite(value)) return 'gray'
  if (value >= 1000) return 'red'
  if (value >= 500) return 'orange'
  if (value >= 200) return 'green'
  return 'gray'
}

export function batteryText(n: WorkerNode): string {
  if (n.battery_level == null) return '—'
  const parts = [Math.round(n.battery_level) + '%']
  if (n.battery_charging) parts.push('⚡')
  else if (n.battery_hours != null) parts.push(Number(n.battery_hours).toFixed(1) + 'h')
  if (n.battery_temp != null) parts.push(Number(n.battery_temp).toFixed(0) + '°C')
  return parts.join(' ')
}

export function parseWorkerCapabilities(raw?: string): {
  sources: string[]
  role_switch: boolean
  platform_tag?: string
  has_native?: boolean
} {
  if (!raw) return { sources: [], role_switch: false }
  try {
    const parsed = JSON.parse(raw)
    return {
      sources: Array.isArray(parsed.sources) ? parsed.sources : [],
      role_switch: Boolean(parsed.role_switch),
      platform_tag: parsed.platform_tag,
      has_native: Boolean(parsed.has_native),
    }
  } catch {
    return { sources: [], role_switch: false }
  }
}

export const SCHEDULER_LANE_META: Record<
  string,
  { label: string; color: string; order: number }
> = {
  detail_hot: { label: '热号详情', color: '#f59e0b', order: 0 },
  detail: { label: '详情抓取', color: '#f97316', order: 1 },
  list: { label: '列表巡检', color: '#10b981', order: 2 },
  backfill_list: { label: '向后列表', color: '#ec4899', order: 3 },
  backfill_detail: { label: '向后详情', color: '#f43f5e', order: 4 },
}

export function fmtDurationMs(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms) || ms <= 0) return '—'
  if (ms < 1000) return `${Math.round(ms)}ms`
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)}s`
  return `${(ms / 60_000).toFixed(1)}m`
}

export function taskTypeLabel(t: string): string {
  if (t === 'detail_hot') return '热号详情'
  if (t === 'list') return '列表'
  if (t === 'detail') return '详情'
  if (t === 'backfill_list') return '向后列表'
  if (t === 'backfill_detail') return '向后详情'
  return t || '—'
}

export function taskStatusInfo(status: string): { label: string; cls: string } {
  if (status === 'done' || status === 'completed') return { label: '完成', cls: 'green' }
  if (status === 'leased') return { label: '执行中', cls: 'blue' }
  if (status === 'pending') return { label: '等待', cls: 'orange' }
  if (status === 'dead' || status === 'failed') return { label: '死信', cls: 'red' }
  if (status === 'cancelled') return { label: '已取消', cls: 'gray' }
  return { label: status || '—', cls: 'gray' }
}

export function isHighlightGold(h: string): boolean {
  return (
    h.includes('虚狩') ||
    h.includes('满命') ||
    h.includes('天赏') ||
    h.includes('典藏') ||
    h.includes('顶流')
  )
}
