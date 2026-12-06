import { ref, shallowRef } from 'vue'
import { defineStore } from 'pinia'
import type { TabKey, ValuationData } from '@/types/api'

export type ThemeMode = 'dark' | 'light'

export interface ToastItem {
  id: number
  text: string
  tone: 'info' | 'ok' | 'err'
}

function readInitialTheme(): ThemeMode {
  try {
    const stored = localStorage.getItem('glass:theme')
    if (stored === 'light' || stored === 'dark') return stored
  } catch {
    /* ignore */
  }
  return document.documentElement.getAttribute('data-theme') === 'dark' ? 'dark' : 'light'
}

function readSplashEnabled(): boolean {
  try {
    return localStorage.getItem('glass:splash') !== 'off'
  } catch {
    return true
  }
}

const TAB_KEYS: readonly TabKey[] = [
  'overview',
  'bargains',
  'accounts',
  'favorites',
  'game',
  'admin',
  'settings',
]

function tabFromHash(): TabKey | null {
  const raw = window.location.hash.replace(/^#\/?/, '')
  return (TAB_KEYS as readonly string[]).includes(raw) ? (raw as TabKey) : null
}

export const useAppStore = defineStore('app', () => {
  const restoredTab = tabFromHash()
  const activeTab = shallowRef<TabKey>(restoredTab ?? 'bargains')
  const hasRestoredTab = restoredTab !== null
  const theme = shallowRef<ThemeMode>(readInitialTheme())
  const clusterOnline = shallowRef(true)

  // Cross-view game handoff
  const bargainGame = shallowRef<string>('')
  const analysisGame = shallowRef<string>('')

  // Global modals
  const valuationOpen = shallowRef(false)
  const valuationAccountId = shallowRef<number | null>(null)
  const valuationPreloaded = shallowRef<{ data: ValuationData; elapsedMs?: number } | null>(null)
  const valuationVipLocked = shallowRef(false)

  const execWorkerId = shallowRef<string | null>(null)
  const tasksModalOpen = shallowRef(false)
  const taskDetailId = shallowRef<number | null>(null)
  const passwordModalOpen = shallowRef(false)

  // Boot splash animation state (plays on fresh page load and can be replayed)
  const splashEnabled = shallowRef(readSplashEnabled())
  const splashVisible = shallowRef(splashEnabled.value)
  const splashSeq = shallowRef(1)

  function dismissSplash(): void {
    splashVisible.value = false
  }

  function replaySplash(): void {
    splashSeq.value += 1
    splashVisible.value = true
  }

  function setSplashEnabled(enabled: boolean): void {
    splashEnabled.value = enabled
    try {
      localStorage.setItem('glass:splash', enabled ? 'on' : 'off')
    } catch {
      /* ignore */
    }
    if (!enabled) splashVisible.value = false
  }

  // Toasts
  const toasts = ref<ToastItem[]>([])
  let nextToastId = 1

  function notify(text: string, tone: 'info' | 'ok' | 'err' = 'info', duration = 3000): void {
    const id = nextToastId++
    toasts.value.push({ id, text, tone })
    window.setTimeout(() => {
      toasts.value = toasts.value.filter((t) => t.id !== id)
    }, duration)
  }

  function dismissToast(id: number): void {
    toasts.value = toasts.value.filter((t) => t.id !== id)
  }

  function applyTheme(next: ThemeMode): void {
    theme.value = next
    document.documentElement.setAttribute('data-theme', next)
    try {
      localStorage.setItem('glass:theme', next)
    } catch {
      /* ignore */
    }
  }

  function toggleTheme(): void {
    applyTheme(theme.value === 'dark' ? 'light' : 'dark')
  }

  function applyTab(tab: TabKey): void {
    activeTab.value = tab
    window.scrollTo({ top: 0, behavior: 'smooth' })
  }

  function switchTab(tab: TabKey, replace = false): void {
    applyTab(tab)
    const target = `#${tab}`
    if (window.location.hash === target) return
    if (replace) {
      window.history.replaceState(null, '', target)
    } else {
      window.location.hash = tab
    }
  }

  /** Rewrites the hash to the current tab without adding history. */
  function syncHash(): void {
    const target = `#${activeTab.value}`
    if (window.location.hash !== target) {
      window.history.replaceState(null, '', target)
    }
  }

  function goToBargains(game?: string): void {
    if (game) bargainGame.value = game
    switchTab('bargains')
  }

  function openValuation(accountId: number): void {
    valuationVipLocked.value = false
    valuationPreloaded.value = null
    valuationAccountId.value = accountId
    valuationOpen.value = true
  }

  function openValuationData(data: ValuationData, elapsedMs?: number): void {
    valuationVipLocked.value = false
    valuationAccountId.value = data.account_id
    valuationPreloaded.value = { data, elapsedMs }
    valuationOpen.value = true
  }

  function openValuationVipRequired(): void {
    valuationAccountId.value = null
    valuationPreloaded.value = null
    valuationVipLocked.value = true
    valuationOpen.value = true
  }

  function closeValuation(): void {
    valuationOpen.value = false
  }

  function openExec(workerId: string): void {
    execWorkerId.value = workerId
  }

  function closeExec(): void {
    execWorkerId.value = null
  }

  function openTaskDetail(id: number): void {
    taskDetailId.value = id
  }

  function closeTaskDetail(): void {
    taskDetailId.value = null
  }

  return {
    activeTab,
    hasRestoredTab,
    theme,
    clusterOnline,
    bargainGame,
    analysisGame,
    valuationOpen,
    valuationAccountId,
    valuationPreloaded,
    valuationVipLocked,
    execWorkerId,
    tasksModalOpen,
    taskDetailId,
    passwordModalOpen,
    splashVisible,
    splashEnabled,
    splashSeq,
    toasts,
    notify,
    dismissToast,
    dismissSplash,
    replaySplash,
    setSplashEnabled,
    applyTheme,
    toggleTheme,
    switchTab,
    syncHash,
    applyTab,
    tabFromHash,
    goToBargains,
    openValuation,
    openValuationData,
    openValuationVipRequired,
    closeValuation,
    openExec,
    closeExec,
    openTaskDetail,
    closeTaskDetail,
  }
})
