import { computed, shallowRef } from 'vue'
import { defineStore } from 'pinia'
import { authApi } from '@/api'
import {
  setDeviceApprovalRequiredHandler,
  setSessionExpiredHandler,
  setTotpSetupRequiredHandler,
} from '@/api/client'
import type { TabKey, User } from '@/types/api'

export const useAuthStore = defineStore('auth', () => {
  const user = shallowRef<User | null>(null)
  const booted = shallowRef(false)
  const needsBootstrap = shallowRef(false)
  const sessionHint = shallowRef('')
  const totpSetupRequired = shallowRef(false)
  const totpSetupOpen = shallowRef(false)
  const deviceApprovalOpen = shallowRef(false)

  const isAuthenticated = computed(() => user.value !== null)
  const isAdmin = computed(() => user.value?.role === 'admin')
  const isVipOrAdmin = computed(
    () => user.value?.role === 'vip' || user.value?.role === 'admin',
  )
  const totpEnabled = computed(() => Boolean(user.value?.totp_enabled))

  function canAccessTab(tab: TabKey): boolean {
    if (!user.value) return false
    if (tab === 'overview' || tab === 'admin' || tab === 'settings') {
      return user.value.role === 'admin'
    }
    if (tab === 'game') {
      return user.value.role === 'vip' || user.value.role === 'admin'
    }
    return true
  }

  function defaultLandingTab(): TabKey {
    return user.value?.role === 'admin' ? 'overview' : 'bargains'
  }

  async function refreshBootstrapStatus(): Promise<void> {
    try {
      const st = await authApi.status()
      needsBootstrap.value = Boolean(st?.needs_bootstrap)
    } catch {
      needsBootstrap.value = false
    }
  }

  function setUser(next: User | null): void {
    user.value = next
    if (next) {
      sessionHint.value = ''
      const url = new URL(window.location.href)
      if (url.searchParams.has('invite')) {
        url.searchParams.delete('invite')
        window.history.replaceState({}, '', url.pathname + url.search + url.hash)
      }
    }
  }

  async function boot(): Promise<void> {
    setSessionExpiredHandler(() => {
      if (user.value !== null) {
        user.value = null
        totpSetupRequired.value = false
        totpSetupOpen.value = false
        deviceApprovalOpen.value = false
        sessionHint.value = '登录会话已失效，请重新登录'
        void refreshBootstrapStatus()
      }
    })
    setTotpSetupRequiredHandler(() => {
      if (!user.value || user.value.role !== 'admin' || user.value.totp_enabled) return
      totpSetupRequired.value = true
      totpSetupOpen.value = true
    })
    setDeviceApprovalRequiredHandler(() => {
      if (user.value !== null) {
        deviceApprovalOpen.value = true
      }
    })
    try {
      const res = await authApi.me()
      if (res?.user) {
        setUser(res.user)
        booted.value = true
        return
      }
    } catch {
      /* not signed in */
    }
    await refreshBootstrapStatus()
    booted.value = true
  }

  async function login(username: string, password: string, totpCode?: string): Promise<User> {
    const res = await authApi.login(
      totpCode
        ? { username, password, totp_code: totpCode }
        : { username, password },
    )
    setUser(res.user)
    return res.user
  }

  async function register(payload: {
    invite_code: string
    username: string
    display_name: string
    password: string
  }): Promise<User> {
    const res = await authApi.register(payload)
    setUser(res.user)
    return res.user
  }

  async function bootstrap(payload: {
    username: string
    display_name: string
    password: string
  }): Promise<User> {
    const res = await authApi.bootstrap(payload)
    needsBootstrap.value = false
    setUser(res.user)
    return res.user
  }

  async function logout(): Promise<void> {
    try {
      await authApi.logout()
    } catch {
      /* ignore */
    }
    user.value = null
    sessionHint.value = ''
    totpSetupRequired.value = false
    totpSetupOpen.value = false
    deviceApprovalOpen.value = false
    await refreshBootstrapStatus()
  }

  async function refreshUser(): Promise<void> {
    const res = await authApi.me()
    if (res?.user) {
      user.value = res.user
    }
  }

  function openTotpSetup(): void {
    if (totpEnabled.value) return
    totpSetupRequired.value = false
    totpSetupOpen.value = true
  }

  function closeTotpSetup(): void {
    if (totpSetupRequired.value) return
    totpSetupOpen.value = false
  }

  function finishTotpSetup(): void {
    totpSetupRequired.value = false
    totpSetupOpen.value = false
  }

  function closeDeviceApproval(): void {
    deviceApprovalOpen.value = false
  }

  return {
    user,
    booted,
    needsBootstrap,
    sessionHint,
    totpSetupRequired,
    totpSetupOpen,
    deviceApprovalOpen,
    isAuthenticated,
    isAdmin,
    isVipOrAdmin,
    totpEnabled,
    canAccessTab,
    defaultLandingTab,
    boot,
    login,
    register,
    bootstrap,
    logout,
    refreshUser,
    openTotpSetup,
    closeTotpSetup,
    finishTotpSetup,
    closeDeviceApproval,
  }
})
