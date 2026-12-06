<script setup lang="ts">
import { defineAsyncComponent, onMounted, onUnmounted, watch, type Component } from 'vue'
import AppNav from '@/components/common/AppNav.vue'
import TenantWatermark from '@/components/common/TenantWatermark.vue'
import ToastHost from '@/components/common/ToastHost.vue'
import AuthGate from '@/components/auth/AuthGate.vue'
import PasswordModal from '@/components/auth/PasswordModal.vue'
import TotpSetupModal from '@/components/auth/TotpSetupModal.vue'
import DeviceApprovalModal from '@/components/auth/DeviceApprovalModal.vue'
import ReauthHost from '@/components/auth/ReauthHost.vue'
import ExecTerminalModal from '@/components/overview/ExecTerminalModal.vue'
import AllTasksModal from '@/components/overview/AllTasksModal.vue'
import TaskDetailModal from '@/components/overview/TaskDetailModal.vue'
import { useAuthStore } from '@/stores/auth'
import { useAppStore } from '@/stores/app'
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
const SettingsView = lazyView(() => import('@/views/SettingsView.vue'))
const AdminView = lazyView(() => import('@/views/AdminView.vue'))

const auth = useAuthStore()
const app = useAppStore()

app.applyTheme(app.theme)

function enterApp(): void {
  if (!app.hasRestoredTab || !auth.canAccessTab(app.activeTab)) {
    app.switchTab(auth.defaultLandingTab(), true)
  } else {
    app.syncHash()
  }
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
  <ToastHost />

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
      <OverviewView v-if="app.activeTab === 'overview'" />
      <AdminView v-else-if="app.activeTab === 'admin' && auth.canAccessTab('admin')" />
      <SettingsView v-else-if="app.activeTab === 'settings'" />
      <OverviewView v-else />
    </main>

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
</style>
