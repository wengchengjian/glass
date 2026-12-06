import { ref, shallowRef } from 'vue'
import { defineStore } from 'pinia'
import type { TabKey } from '@/types/api'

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

const TAB_KEYS: readonly TabKey[] = ['overview', 'admin', 'settings']

function tabFromHash(): TabKey | null {
  const raw = window.location.hash.replace(/^#\/?/, '')
  return (TAB_KEYS as readonly string[]).includes(raw) ? (raw as TabKey) : null
}

export const useAppStore = defineStore('app', () => {
  const restoredTab = tabFromHash()
  const activeTab = shallowRef<TabKey>(restoredTab ?? 'overview')
  const hasRestoredTab = restoredTab !== null
  const theme = shallowRef<ThemeMode>(readInitialTheme())
  const clusterOnline = shallowRef(true)

  // Global modals
  const execWorkerId = shallowRef<string | null>(null)
  const tasksModalOpen = shallowRef(false)
  const taskDetailId = shallowRef<number | null>(null)
  const passwordModalOpen = shallowRef(false)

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
    execWorkerId,
    tasksModalOpen,
    taskDetailId,
    passwordModalOpen,
    toasts,
    notify,
    dismissToast,
    applyTheme,
    toggleTheme,
    switchTab,
    syncHash,
    applyTab,
    tabFromHash,
    openExec,
    closeExec,
    openTaskDetail,
    closeTaskDetail,
  }
})
