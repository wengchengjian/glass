<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, shallowRef, useTemplateRef, watch } from 'vue'
import BrandMark from './BrandMark.vue'
import { useAuthStore } from '@/stores/auth'
import { useAppStore } from '@/stores/app'
import { ROLE_BADGE_TEXT } from '@/utils/format'
import type { TabKey } from '@/types/api'

const auth = useAuthStore()
const app = useAppStore()

const emit = defineEmits<{
  logout: []
}>()

interface NavItem {
  key: TabKey
  label: string
  badge?: string
}

const navItems = computed<NavItem[]>(() => {
  const all: NavItem[] = [
    { key: 'overview', label: '总览' },
    {
      key: 'bargains',
      label: '捡漏榜',
      badge: auth.isVipOrAdmin ? '20' : '5',
    },
    { key: 'accounts', label: '账号' },
    { key: 'favorites', label: '收藏' },
    { key: 'game', label: '分析' },
    { key: 'admin', label: '成员' },
    { key: 'settings', label: '设置' },
  ]
  return all.filter((item) => auth.canAccessTab(item.key))
})

const displayName = computed(() => auth.user?.display_name || auth.user?.username || '—')
const initial = computed(() => (displayName.value.trim()[0] || 'G').toUpperCase())
const roleText = computed(() => (auth.user ? ROLE_BADGE_TEXT[auth.user.role] : 'MEMBER'))

// User popover menu
const menuOpen = shallowRef(false)
const menuRoot = useTemplateRef<HTMLDivElement>('menuRoot')

function onDocPointerDown(e: MouseEvent): void {
  if (!menuOpen.value) return
  if (menuRoot.value && !menuRoot.value.contains(e.target as Node)) {
    menuOpen.value = false
  }
}

// Floating Liquid Glass Dock sliding active pill
const dockTrack = useTemplateRef<HTMLDivElement>('dockTrack')
const pillStyle = ref<{ transform: string; width: string; opacity: number }>({
  transform: 'translateX(0px)',
  width: '0px',
  opacity: 0,
})
const dockReady = shallowRef(false)
const dockCompact = shallowRef(false)
let dockRo: ResizeObserver | null = null
let lastScrollY = 0

function measureDockPill(): void {
  const track = dockTrack.value
  if (!track) return
  const idx = navItems.value.findIndex((item) => item.key === app.activeTab)
  if (idx < 0) {
    pillStyle.value = { ...pillStyle.value, opacity: 0 }
    return
  }
  const btn = track.querySelectorAll<HTMLButtonElement>('[data-dock-btn]')[idx]
  if (!btn) return
  pillStyle.value = {
    transform: `translateX(${btn.offsetLeft - 5}px)`,
    width: `${btn.offsetWidth}px`,
    opacity: 1,
  }
}

function onScroll(): void {
  const y = window.scrollY
  if (y > 96 && y > lastScrollY + 6) {
    dockCompact.value = true
  } else if (y < lastScrollY - 6 || y <= 48) {
    dockCompact.value = false
  }
  lastScrollY = y
}

watch(
  () => [app.activeTab, navItems.value.length],
  async () => {
    await nextTick()
    measureDockPill()
  },
)

onMounted(async () => {
  document.addEventListener('pointerdown', onDocPointerDown)
  window.addEventListener('scroll', onScroll, { passive: true })
  await nextTick()
  measureDockPill()
  requestAnimationFrame(() => {
    dockReady.value = true
  })
  if (dockTrack.value && typeof ResizeObserver !== 'undefined') {
    dockRo = new ResizeObserver(measureDockPill)
    dockRo.observe(dockTrack.value)
  }
})

onUnmounted(() => {
  document.removeEventListener('pointerdown', onDocPointerDown)
  window.removeEventListener('scroll', onScroll)
  dockRo?.disconnect()
  dockRo = null
})

function openPasswordModal(): void {
  menuOpen.value = false
  app.passwordModalOpen = true
}

function triggerLogout(): void {
  menuOpen.value = false
  emit('logout')
}
</script>

<template>
  <!-- Minimal iOS 26 Top Bar -->
  <header class="topbar">
    <div class="topbar-inner">
      <div class="topbar-left">
        <BrandMark clickable @click="app.switchTab(auth.defaultLandingTab())" />
        <span
          v-if="auth.isAdmin"
          class="live-chip"
          :class="{ offline: !app.clusterOnline }"
          title="集群实时状态"
        >
          <i class="live-dot" />
          <span>{{ app.clusterOnline ? '在线' : '离线' }}</span>
        </span>
      </div>

      <div class="topbar-right">
        <button
          type="button"
          class="icon-circle link-replay-btn"
          aria-label="重播开屏动画"
          title="重播开屏动画"
          @click="app.replaySplash()"
        >
          <svg viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <path
              d="M10 2.5L12.1 7.9L17.5 10L12.1 12.1L10 17.5L7.9 12.1L2.5 10L7.9 7.9L10 2.5Z"
              stroke="currentColor"
              stroke-width="1.5"
              stroke-linejoin="round"
            />
          </svg>
        </button>

        <button
          type="button"
          class="icon-circle"
          aria-label="切换明暗外观"
          :title="app.theme === 'dark' ? '切换浅色外观' : '切换深色外观'"
          @click="app.toggleTheme()"
        >
          <svg v-if="app.theme === 'dark'" viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <circle cx="10" cy="10" r="3.6" stroke="currentColor" stroke-width="1.6" />
            <path
              d="M10 2.6V4.2M10 15.8V17.4M17.4 10H15.8M4.2 10H2.6M15.2 4.8L14.1 5.9M5.9 14.1L4.8 15.2M15.2 15.2L14.1 14.1M5.9 5.9L4.8 4.8"
              stroke="currentColor"
              stroke-width="1.6"
              stroke-linecap="round"
            />
          </svg>
          <svg v-else viewBox="0 0 20 20" fill="none" aria-hidden="true">
            <path
              d="M15.6 12.6A6.4 6.4 0 0 1 7.4 4.4a6.4 6.4 0 1 0 8.2 8.2Z"
              stroke="currentColor"
              stroke-width="1.6"
              stroke-linejoin="round"
            />
          </svg>
        </button>

        <div ref="menuRoot" class="user-menu-wrap">
          <button
            type="button"
            class="user-trigger"
            :aria-expanded="menuOpen"
            aria-haspopup="menu"
            @click="menuOpen = !menuOpen"
          >
            <span class="user-avatar">{{ initial }}</span>
            <span class="user-name">{{ displayName }}</span>
            <em class="role-badge" :class="auth.user?.role || 'member'">{{ roleText }}</em>
          </button>

          <Transition name="popover-spring">
            <div v-if="menuOpen" class="user-popover liquid-glass" role="menu">
              <div class="pop-header">
                <div class="pop-name">{{ displayName }}</div>
                <div class="pop-sub mono">{{ auth.user?.username }} · {{ roleText }}</div>
              </div>
              <div class="pop-sep" />
              <button type="button" class="pop-item" role="menuitem" @click="openPasswordModal">
                <svg viewBox="0 0 18 18" fill="none" aria-hidden="true">
                  <rect x="3.5" y="8" width="11" height="7" rx="2" stroke="currentColor" stroke-width="1.5" />
                  <path d="M6 8V5.8a3 3 0 1 1 6 0V8" stroke="currentColor" stroke-width="1.5" />
                </svg>
                <span>修改密码</span>
              </button>
              <button type="button" class="pop-item danger" role="menuitem" @click="triggerLogout">
                <svg viewBox="0 0 18 18" fill="none" aria-hidden="true">
                  <path
                    d="M7 3.5H4.8A1.8 1.8 0 0 0 3 5.3v7.4a1.8 1.8 0 0 0 1.8 1.8H7M11.5 12.2L15 9l-3.5-3.2M14.6 9H7.2"
                    stroke="currentColor"
                    stroke-width="1.5"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                  />
                </svg>
                <span>退出登录</span>
              </button>
            </div>
          </Transition>
        </div>
      </div>
    </div>
  </header>

  <!-- iOS 26 Floating Liquid Glass Capsule Dock (Godly-657 inspired) -->
  <nav
    class="dock-shell"
    :class="{ compact: dockCompact }"
    aria-label="主导航"
    @mouseenter="dockCompact = false"
  >
    <div
      ref="dockTrack"
      class="dock-pill"
      :class="{ 'is-ready': dockReady }"
      role="tablist"
      aria-label="页面切换"
    >
      <span class="dock-active-pill" :style="pillStyle" aria-hidden="true" />
      <button
        v-for="item in navItems"
        :key="item.key"
        type="button"
        role="tab"
        data-dock-btn
        class="dock-btn"
        :class="{ active: app.activeTab === item.key }"
        :aria-selected="app.activeTab === item.key"
        :aria-current="app.activeTab === item.key ? 'page' : undefined"
        @click="app.switchTab(item.key)"
      >
        <!-- Crisp SF-style line icons -->
        <svg v-if="item.key === 'overview'" class="dock-ico" viewBox="0 0 20 20" fill="none" aria-hidden="true">
          <rect x="2.8" y="2.8" width="6.2" height="6.2" rx="1.8" stroke="currentColor" stroke-width="1.6" />
          <rect x="11" y="2.8" width="6.2" height="6.2" rx="1.8" stroke="currentColor" stroke-width="1.6" />
          <rect x="2.8" y="11" width="6.2" height="6.2" rx="1.8" stroke="currentColor" stroke-width="1.6" />
          <rect x="11" y="11" width="6.2" height="6.2" rx="1.8" stroke="currentColor" stroke-width="1.6" />
        </svg>
        <svg v-else-if="item.key === 'bargains'" class="dock-ico" viewBox="0 0 20 20" fill="none" aria-hidden="true">
          <path
            d="M10.8 2.6L4.5 11.2h4.7l-.7 6.2 6.8-8.8h-4.8l.3-6Z"
            stroke="currentColor"
            stroke-width="1.6"
            stroke-linejoin="round"
          />
        </svg>
        <svg v-else-if="item.key === 'accounts'" class="dock-ico" viewBox="0 0 20 20" fill="none" aria-hidden="true">
          <circle cx="9.2" cy="9.2" r="5.6" stroke="currentColor" stroke-width="1.6" />
          <path d="M13.6 13.6L17.2 17.2" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" />
        </svg>
        <svg v-else-if="item.key === 'favorites'" class="dock-ico" viewBox="0 0 20 20" fill="none" aria-hidden="true">
          <path
            d="M10 3.2l2.1 4.2 4.6.7-3.3 3.2.8 4.6-4.2-2.2-4.2 2.2.8-4.6L3.3 8.1l4.6-.7L10 3.2Z"
            stroke="currentColor"
            stroke-width="1.5"
            stroke-linejoin="round"
          />
        </svg>
        <svg v-else-if="item.key === 'game'" class="dock-ico" viewBox="0 0 20 20" fill="none" aria-hidden="true">
          <path
            d="M3.2 15.2L7.5 10.2l3.3 2.8 5.8-7.4"
            stroke="currentColor"
            stroke-width="1.7"
            stroke-linecap="round"
            stroke-linejoin="round"
          />
        </svg>
        <svg v-else-if="item.key === 'admin'" class="dock-ico" viewBox="0 0 20 20" fill="none" aria-hidden="true">
          <circle cx="8" cy="7.2" r="3" stroke="currentColor" stroke-width="1.5" />
          <path d="M3 16c.6-2.5 2.5-4 5-4s4.4 1.5 5 4" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
          <path d="M14.5 7.5v4M12.5 9.5h4" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
        </svg>
        <svg v-else class="dock-ico" viewBox="0 0 20 20" fill="none" aria-hidden="true">
          <circle cx="10" cy="10" r="2.7" stroke="currentColor" stroke-width="1.5" />
          <path
            d="M10 3v2M10 15v2M17 10h-2M5 10H3M14.9 5.1l-1.4 1.4M6.5 13.5l-1.4 1.4M14.9 14.9l-1.4-1.4M6.5 6.5L5.1 5.1"
            stroke="currentColor"
            stroke-width="1.5"
            stroke-linecap="round"
          />
        </svg>
        <span class="dock-label">{{ item.label }}</span>
      </button>
    </div>
  </nav>
</template>

<style scoped>
/* ---------- Minimal Floating Top Bar ---------- */
.topbar {
  position: sticky;
  top: 0;
  z-index: var(--z-nav);
  background: var(--glass-bg);
  backdrop-filter: blur(24px) saturate(180%);
  -webkit-backdrop-filter: blur(24px) saturate(180%);
  border-bottom: 1px solid var(--line);
}
.topbar-inner {
  max-width: 1220px;
  margin: 0 auto;
  height: 56px;
  padding: 0 20px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}
@media (max-width: 640px) {
  .topbar-inner {
    padding: 0 14px;
    height: 52px;
  }
}
.topbar-left,
.topbar-right {
  display: flex;
  align-items: center;
  gap: 10px;
}

.live-chip {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 24px;
  padding: 0 9px;
  border-radius: var(--radius-pill);
  background: var(--green-soft);
  color: var(--green);
  font-size: 11.5px;
  font-weight: 600;
}
.live-chip.offline {
  background: var(--red-soft);
  color: var(--red);
}
.live-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
  animation: livePulse 2.2s ease-in-out infinite;
}
@keyframes livePulse {
  0%,
  100% {
    opacity: 1;
    transform: scale(1);
  }
  50% {
    opacity: 0.45;
    transform: scale(0.82);
  }
}

.icon-circle {
  width: 34px;
  height: 34px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
  box-shadow: var(--shadow-sm);
  transition: transform 180ms var(--spring-snappy), border-color 160ms var(--ease),
    background-color 160ms var(--ease);
}
.icon-circle svg {
  width: 17px;
  height: 17px;
}
.icon-circle:hover {
  border-color: var(--line-strong);
  transform: scale(1.05);
}
.icon-circle:active {
  transform: scale(0.93);
}

.user-menu-wrap {
  position: relative;
}
.user-trigger {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  height: 34px;
  padding: 3px 10px 3px 4px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 13px;
  font-weight: 500;
  cursor: pointer;
  box-shadow: var(--shadow-sm);
  transition: border-color 160ms var(--ease), transform 140ms var(--spring-press);
}
.user-trigger:hover {
  border-color: var(--line-strong);
}
.user-trigger:active {
  transform: scale(0.97);
}
.user-avatar {
  width: 26px;
  height: 26px;
  border-radius: var(--radius-pill);
  background: var(--grad-brand);
  color: #ffffff;
  font-size: 12px;
  font-weight: 700;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  box-shadow: 0 2px 8px rgba(232, 76, 61, 0.28);
}
.link-replay-btn {
  color: var(--accent);
}
.user-name {
  max-width: 100px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
@media (max-width: 520px) {
  .user-name {
    display: none;
  }
}

.user-popover {
  position: absolute;
  top: calc(100% + 10px);
  right: 0;
  width: 210px;
  padding: 6px;
  border-radius: 18px;
  z-index: var(--z-popover);
  transform-origin: top right;
}
.pop-header {
  padding: 8px 10px;
}
.pop-name {
  font-size: 13.5px;
  font-weight: 600;
  color: var(--text);
}
.pop-sub {
  font-size: 11.5px;
  color: var(--faint);
  margin-top: 2px;
}
.pop-sep {
  height: 1px;
  background: var(--line);
  margin: 4px 6px;
}
.pop-item {
  display: flex;
  align-items: center;
  gap: 9px;
  width: 100%;
  padding: 9px 10px;
  border: none;
  border-radius: 12px;
  background: transparent;
  color: var(--text);
  font-size: 13px;
  font-weight: 500;
  cursor: pointer;
  transition: background-color 140ms var(--ease);
}
.pop-item svg {
  width: 16px;
  height: 16px;
  color: var(--muted);
}
.pop-item:hover {
  background: var(--surface-2);
}
.pop-item.danger {
  color: var(--red);
}
.pop-item.danger svg {
  color: var(--red);
}
.pop-item.danger:hover {
  background: var(--red-soft);
}

/* ---------- Floating iOS 26 Liquid Glass Capsule Dock ---------- */
.dock-shell {
  position: fixed;
  left: 50%;
  bottom: max(18px, env(safe-area-inset-bottom));
  transform: translateX(-50%);
  z-index: var(--z-nav);
  max-width: calc(100vw - 24px);
  transition: transform 340ms var(--spring-fluid), opacity 220ms var(--ease);
}
.dock-shell.compact {
  transform: translateX(-50%) translateY(6px) scale(0.92);
  opacity: 0.92;
}
.dock-pill {
  position: relative;
  display: inline-flex;
  align-items: center;
  gap: 2px;
  padding: 5px;
  border-radius: var(--radius-pill);
  background: var(--dock-bg);
  border: 1px solid var(--dock-border);
  box-shadow: var(--dock-shadow), var(--dock-specular);
  backdrop-filter: blur(28px) saturate(190%);
  -webkit-backdrop-filter: blur(28px) saturate(190%);
  max-width: 100%;
  overflow-x: auto;
  scrollbar-width: none;
}
.dock-pill::-webkit-scrollbar {
  display: none;
}
.dock-active-pill {
  position: absolute;
  top: 5px;
  bottom: 5px;
  left: 5px;
  border-radius: var(--radius-pill);
  background: var(--dock-pill);
  box-shadow: 0 2px 10px rgba(0, 0, 0, 0.22);
  pointer-events: none;
  z-index: 0;
}
.dock-pill.is-ready .dock-active-pill {
  transition: transform 360ms var(--spring-snappy), width 320ms var(--spring-snappy),
    opacity 180ms var(--ease);
}
.dock-btn {
  position: relative;
  z-index: 1;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  height: 40px;
  padding: 0 15px;
  border: none;
  border-radius: var(--radius-pill);
  background: transparent;
  color: var(--dock-text);
  font-size: 13px;
  font-weight: 500;
  white-space: nowrap;
  cursor: pointer;
  transition: color 180ms var(--ease), transform 140ms var(--spring-press);
}
.dock-btn:hover {
  color: #ffffff;
}
.dock-btn:active {
  transform: scale(0.94);
}
.dock-btn.active {
  color: var(--dock-text-active);
  font-weight: 600;
}
.dock-ico {
  width: 17px;
  height: 17px;
  flex: none;
}

@media (max-width: 640px) {
  .dock-btn {
    height: 38px;
    padding: 0 11px;
    gap: 4px;
    font-size: 12px;
  }
  .dock-ico {
    width: 16px;
    height: 16px;
  }
}
@media (max-width: 440px) {
  .dock-label {
    display: none;
  }
  .dock-btn.active .dock-label {
    display: inline;
  }
  .dock-btn {
    padding: 0 12px;
  }
}
</style>
