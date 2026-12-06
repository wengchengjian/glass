<script setup lang="ts">
import { defineAsyncComponent, onMounted, onUnmounted, watch, type Component } from 'vue'
import AppNav from '@/components/common/AppNav.vue'
import BootSplash from '@/components/common/BootSplash.vue'
import TenantWatermark from '@/components/common/TenantWatermark.vue'
import ToastHost from '@/components/common/ToastHost.vue'
import AuthGate from '@/components/auth/AuthGate.vue'
import PasswordModal from '@/components/auth/PasswordModal.vue'
import TotpSetupModal from '@/components/auth/TotpSetupModal.vue'
import DeviceApprovalModal from '@/components/auth/DeviceApprovalModal.vue'
import ReauthHost from '@/components/auth/ReauthHost.vue'
import ValuationModal from '@/components/bargains/ValuationModal.vue'
import ExecTerminalModal from '@/components/overview/ExecTerminalModal.vue'
import AllTasksModal from '@/components/overview/AllTasksModal.vue'
import TaskDetailModal from '@/components/overview/TaskDetailModal.vue'
import { useAuthStore } from '@/stores/auth'
import { useAppStore } from '@/stores/app'
import { useMappingsStore } from '@/stores/mappings'
import { reloadIfStaleUi } from '@/utils/buildCheck'

function isChunkLoadError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error)
  return /Failed to fetch dynamically imported module|Importing a module script failed|error loading dynamically imported module/i.test(
    message,
  )
}

function lazyView(loader: () => Promise<Component>) {
  return defineAsyncComponent({
    loader,
    onError(error, _retry, fail) {
      if (isChunkLoadError(error)) {
        const last = Number(sessionStorage.getItem('glass-chunk-reload') || '0')
        if (Date.now() - last > 10_000) {
          sessionStorage.setItem('glass-chunk-reload', String(Date.now()))
          window.location.reload()
          return
        }
      }
      fail()
    },
  })
}

const OverviewView = lazyView(() => import('@/views/OverviewView.vue'))
const BargainsView = lazyView(() => import('@/views/BargainsView.vue'))
const AccountsView = lazyView(() => import('@/views/AccountsView.vue'))
const GameAnalysisView = lazyView(() => import('@/views/GameAnalysisView.vue'))
const SettingsView = lazyView(() => import('@/views/SettingsView.vue'))
const AdminView = lazyView(() => import('@/views/AdminView.vue'))

const auth = useAuthStore()
const app = useAppStore()
const mappings = useMappingsStore()
const isDemo = import.meta.env.MODE === 'pages' || import.meta.env.VITE_DEMO_MODE === '1'

app.applyTheme(app.theme)

function enterApp(): void {
  if (!app.hasRestoredTab || !auth.canAccessTab(app.activeTab)) {
    app.switchTab(auth.defaultLandingTab(), true)
  } else {
    app.syncHash()
  }
  void mappings.ensureLoaded()
}

// AuthGate unmounts as soon as `isAuthenticated` flips, so its `authenticated`
// event is emitted on an unmounted instance (Vue drops it). Drive navigation
// from the state change instead.
watch(
  () => auth.isAuthenticated,
  (isAuthenticated) => {
    if (isAuthenticated) enterApp()
  },
  { immediate: true },
)

function onHashChange(): void {
  const tab = app.tabFromHash()
  if (!tab || tab === app.activeTab || !auth.canAccessTab(tab)) {
    app.syncHash()
    return
  }
  app.applyTab(tab)
}

async function onLogout(): Promise<void> {
  await auth.logout()
  mappings.reset()
  app.notify('已退出登录', 'info')
}

onMounted(async () => {
  window.addEventListener('hashchange', onHashChange)
  void reloadIfStaleUi()
  await auth.boot()
})

onUnmounted(() => {
  window.removeEventListener('hashchange', onHashChange)
})
</script>

<template>
  <BootSplash
    v-if="app.splashVisible"
    :key="app.splashSeq"
    @done="app.dismissSplash()"
  />
  <ToastHost />
  <a
    v-if="isDemo"
    class="demo-badge"
    href="https://github.com/wengchengjian/glass/blob/master/docs/editions.md"
    target="_blank"
    rel="noopener"
    title="了解 Pro 版：已授权平台的生产适配器与真实数据接入"
  >
    社区版演示 · 合成数据 <span class="demo-pro">Pro ↗</span>
  </a>

  <template v-if="!auth.booted">
    <div class="boot-loader">
      <div class="skeleton boot-card" />
    </div>
  </template>

  <AuthGate v-else-if="!auth.isAuthenticated" />

  <template v-else>
    <AppNav @logout="onLogout" />
    <TenantWatermark v-if="auth.user?.role === 'tenant'" />

    <main id="app-main" class="app-main" tabindex="-1">
      <OverviewView v-if="app.activeTab === 'overview' && auth.canAccessTab('overview')" />
      <BargainsView v-else-if="app.activeTab === 'bargains'" />
      <AccountsView
        v-else-if="app.activeTab === 'accounts' || app.activeTab === 'favorites'"
        :favorites-only="app.activeTab === 'favorites'"
      />
      <GameAnalysisView v-else-if="app.activeTab === 'game' && auth.canAccessTab('game')" />
      <AdminView v-else-if="app.activeTab === 'admin' && auth.canAccessTab('admin')" />
      <SettingsView v-else-if="app.activeTab === 'settings' && auth.canAccessTab('settings')" />
      <BargainsView v-else />
    </main>

    <ValuationModal />
    <PasswordModal />
    <TotpSetupModal />
    <DeviceApprovalModal />
    <ReauthHost />
    <ExecTerminalModal v-if="auth.isAdmin" />
    <AllTasksModal v-if="auth.isAdmin" />
    <TaskDetailModal v-if="auth.isAdmin" />
  </template>
</template>

<style scoped>
.boot-loader {
  min-height: 100dvh;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
}
.boot-card {
  width: 100%;
  max-width: 400px;
  height: 320px;
}
.demo-badge {
  position: fixed;
  right: 16px;
  bottom: 16px;
  z-index: 60;
  padding: 5px 10px;
  border-radius: 999px;
  border: 1px solid var(--line);
  background: color-mix(in srgb, var(--surface) 88%, transparent);
  color: var(--muted);
  font-size: 11px;
  letter-spacing: 0.04em;
  text-decoration: none;
  backdrop-filter: blur(12px);
}
.demo-badge:hover {
  color: var(--text);
  border-color: var(--line-strong);
}
.demo-pro {
  color: var(--gold-bright);
  font-weight: 600;
}
@media (max-width: 720px) {
  .demo-badge {
    bottom: 84px;
  }
}
</style>
