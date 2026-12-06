<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import { clusterApi } from '@/api'
import { requestReauth } from '@/auth/reauth'
import { useAppStore } from '@/stores/app'
import type {
  CrawlSource,
  CrawlTarget,
  CredentialStatus,
  ProxyPoolStatus,
} from '@/types/api'

const props = defineProps<{
  open: boolean
  sources: CrawlSource[]
  targets: CrawlTarget[]
  isLeader?: boolean
}>()
const emit = defineEmits<{ refresh: []; close: [] }>()

function closeCatalog(): void {
  addSource.value = null
  credSource.value = null
  emit('close')
}

const app = useAppStore()
// undefined / true 视为 leader；只有显式 false 才按 follower 渲染
const leaderMode = computed(() => props.isLeader !== false)
const busy = ref('')
const addSource = ref<CrawlSource | null>(null)
const addGameId = ref('')
const credSource = ref<CrawlSource | null>(null)
const credStatus = ref<CredentialStatus | null>(null)
const credCookie = ref('')
const credRefresh = ref('')
const credLoading = ref(false)
const credSubmitting = ref(false)
let credSeq = 0
const proxy = ref<ProxyPoolStatus | null>(null)
const proxyBusy = ref(false)
const proxyError = ref(false)
let proxySeq = 0

const gamesBySource = computed(() => {
  const map = new Map<string, CrawlTarget[]>()
  for (const t of props.targets) {
    const list = map.get(t.source) || []
    list.push(t)
    map.set(t.source, list)
  }
  return map
})

const proxyFallback = computed({
  get: () => proxy.value?.fallback || 'direct',
  set: (value: string) => {
    const fallback = value as 'direct' | 'static' | 'raise'
    // 乐观更新；失败时 loadProxy() 会拉回服务端状态
    proxy.value = { ...(proxy.value || {}), fallback }
    void saveProxy({ fallback })
  },
})

async function loadProxy(): Promise<void> {
  if (!leaderMode.value) return
  const seq = ++proxySeq
  try {
    const status = await clusterApi.proxyPool()
    if (seq !== proxySeq) return
    proxy.value = status
    proxyError.value = false
  } catch {
    if (seq !== proxySeq) return
    proxy.value = null
    proxyError.value = true
  }
}

onMounted(() => {
  if (leaderMode.value) void loadProxy()
})

watch(
  () => props.sources,
  () => {
    if (leaderMode.value) void loadProxy()
  },
)

async function toggleSource(s: CrawlSource): Promise<void> {
  busy.value = `source:${s.source}`
  try {
    await clusterApi.updateCrawlSource(s.source, { enabled: !s.enabled })
    app.notify(`${s.name} 已${s.enabled ? '停用' : '启用'}`, 'ok')
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '切换来源失败', 'err')
  } finally {
    busy.value = ''
  }
}

async function toggleSourceProxy(s: CrawlSource): Promise<void> {
  busy.value = `proxy:${s.source}`
  try {
    await clusterApi.updateCrawlSource(s.source, { require_proxy: !s.require_proxy })
    app.notify(`${s.name} 列表任务${s.require_proxy ? '已改为直连' : '已要求代理'}`, 'ok')
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '切换列表代理失败', 'err')
  } finally {
    busy.value = ''
  }
}

async function toggleSourceLease(s: CrawlSource): Promise<void> {
  busy.value = `lease:${s.source}`
  try {
    await clusterApi.updateCrawlSource(s.source, { lease_per_worker: !s.lease_per_worker })
    app.notify(
      `${s.name} 代理租约${s.lease_per_worker ? '已改为共享' : '已改为每 worker 独占'}`,
      'ok',
    )
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '切换代理租约失败', 'err')
  } finally {
    busy.value = ''
  }
}

function openAddGame(s: CrawlSource): void {
  addSource.value = s
  addGameId.value = ''
}

async function submitGame(): Promise<void> {
  const s = addSource.value
  const gameId = addGameId.value.trim()
  if (!s || !gameId) return
  if (busy.value === `game:${s.source}`) return
  busy.value = `game:${s.source}`
  try {
    await clusterApi.addCrawlGame(s.source, gameId)
    app.notify(`${s.name} 已添加游戏 ${gameId}`, 'ok')
    addSource.value = null
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '添加游戏失败', 'err')
  } finally {
    busy.value = ''
  }
}

async function removeGame(s: CrawlSource, t: CrawlTarget): Promise<void> {
  if (!window.confirm(`删除 ${s.name} · 游戏 ${t.game_id}？`)) return
  busy.value = `game:${s.source}`
  try {
    const result = await clusterApi.deleteCrawlGame(s.source, t.game_id)
    if (result.removed === false) {
      app.notify('游戏已不存在', 'info')
    } else {
      app.notify('游戏已删除', 'ok')
    }
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '删除失败', 'err')
  } finally {
    busy.value = ''
  }
}

async function openCredential(s: CrawlSource): Promise<void> {
  credSource.value = s
  credStatus.value = null
  credCookie.value = ''
  credRefresh.value = ''
  credLoading.value = true
  const seq = ++credSeq
  try {
    const status = await clusterApi.credentialStatus(s.source)
    if (credSource.value?.source === s.source && seq === credSeq) credStatus.value = status
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '读取凭据状态失败', 'err')
    if (credSource.value?.source === s.source && seq === credSeq) credSource.value = null
  } finally {
    if (credSource.value?.source === s.source && seq === credSeq) credLoading.value = false
  }
}

function closeCredential(): void {
  if (credSubmitting.value) return
  credSource.value = null
}

async function saveCredential(): Promise<void> {
  if (credLoading.value || credSubmitting.value) return
  const s = credSource.value
  if (!s) return
  const cookie = credCookie.value.trim() ? credCookie.value : ''
  const refresh = credRefresh.value.trim() ? credRefresh.value : ''
  if (!cookie && !refresh) {
    app.notify('cookie / refresh_token 至少填一项', 'err')
    return
  }
  const payload: { cookie?: string; refresh_token?: string; base_version?: number } = {
    base_version: credStatus.value?.version,
  }
  if (cookie) payload.cookie = cookie
  if (refresh) payload.refresh_token = refresh
  await submitCredential(s, payload, false)
}

async function clearCredential(): Promise<void> {
  if (credLoading.value || credSubmitting.value) return
  const s = credSource.value
  if (!s) return
  if (
    !window.confirm(
      `清空 ${s.name} 的 cookie 与 refresh_token？清空后会暂停该来源的补采任务，并取消待执行任务。`,
    )
  ) {
    return
  }
  await submitCredential(
    s,
    {
      cookie: '',
      refresh_token: '',
      base_version: credStatus.value?.version,
    },
    true,
  )
}

async function submitCredential(
  s: CrawlSource,
  payload: { cookie?: string; refresh_token?: string; base_version?: number },
  clearing: boolean,
): Promise<void> {
  if (credSubmitting.value) return
  credSubmitting.value = true
  try {
    const grant = await requestReauth('credential-write', '写入平台凭据')
    await clusterApi.saveCredential(s.source, payload, grant)
    if (credSource.value?.source === s.source) {
      credSource.value = null
      credCookie.value = ''
      credRefresh.value = ''
    }
    app.notify(clearing ? '凭据已清空' : '凭据已更新', 'ok')
    emit('refresh')
  } catch (e) {
    const message = e instanceof Error ? e.message : '保存凭据失败'
    app.notify(
      message.includes('credential version changed')
        ? '凭据版本已变化，已重新加载，请再次保存'
        : message,
      'err',
    )
    // 保留用户已输入的值，只刷新版本状态，方便直接重试
    if (credSource.value?.source === s.source) {
      try {
        const status = await clusterApi.credentialStatus(s.source)
        if (credSource.value?.source === s.source) credStatus.value = status
      } catch {
        // 状态刷新失败时保留旧状态
      }
    }
  } finally {
    credSubmitting.value = false
  }
}

async function saveProxy(payload: {
  enabled?: boolean
  fallback?: 'direct' | 'static' | 'raise'
}): Promise<void> {
  proxyBusy.value = true
  try {
    const result = await clusterApi.saveProxyPool(payload)
    proxySeq += 1  // 丢弃 save 之前发出、save 之后返回的轮询响应
    proxy.value = result.proxy
    proxyError.value = false
    if (result.persisted === false) {
      app.notify(
        `代理池设置已下发 ${result.sent} 个节点，但配置文件写回失败（重启后可能失效）`,
        'err',
      )
    } else {
      app.notify(`代理池设置已下发 ${result.sent} 个节点`, 'ok')
    }
    emit('refresh')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '代理池设置失败', 'err')
    await loadProxy()
  } finally {
    proxyBusy.value = false
  }
}

async function refreshRuntime(): Promise<void> {
  proxyBusy.value = true
  try {
    const result = await clusterApi.refreshRuntime()
    app.notify(`runtime 已刷新 ${result.sent} 个节点`, 'ok')
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '刷新失败', 'err')
  } finally {
    proxyBusy.value = false
  }
}
</script>

<template>
  <BaseModal
    :open="open"
    max-width="860px"
    aria-label="来源与游戏目录"
    @close="closeCatalog"
  >
    <header class="catalog-head">
      <div>
        <div class="eyebrow">SOURCE CATALOG</div>
        <h2>
          来源与游戏目录
          <span class="count">{{ sources.length }}</span>
        </h2>
        <p class="faint">启停来源、增删游戏、维护凭据；更改立即影响调度。</p>
      </div>
      <button type="button" class="chip" @click="closeCatalog">关闭</button>
    </header>

    <div class="source-list">
      <div v-for="s in sources" :key="s.source" class="source-row">
      <div class="source-head">
        <span class="source-dot" />
        <strong>{{ s.name }}</strong>
        <span class="pill blue mono">{{ s.source }}</span>
        <span v-if="s.credential_id" class="chip" :class="{ warn: !s.credential_configured }">
          {{ s.credential_configured ? '凭据已配置' : '凭据缺失' }}
        </span>
        <span class="faint mono">平台 {{ s.platform || '—' }} · 游戏 {{ s.games }}</span>
        <button
          type="button"
          class="chip"
          :class="{ warn: s.require_proxy }"
          :disabled="busy === `proxy:${s.source}`"
          @click="toggleSourceProxy(s)"
        >
          {{ s.require_proxy ? '列表走代理' : '列表直连' }}
        </button>
        <button
          type="button"
          class="chip"
          :class="{ warn: s.lease_per_worker }"
          :disabled="busy === `lease:${s.source}`"
          title="同一 IP 不跨 worker / 主机共享，适合按 IP 计量的站点"
          @click="toggleSourceLease(s)"
        >
          {{ s.lease_per_worker ? '一 IP 一 worker' : '共享 IP' }}
        </button>
        <button
          type="button"
          class="switch-btn"
          :class="{ on: s.enabled }"
          role="switch"
          :aria-checked="s.enabled"
          :disabled="busy === `source:${s.source}`"
          @click="toggleSource(s)"
        >
          <span class="switch-knob" />
        </button>
      </div>

      <div class="game-list">
        <span
          v-for="t in gamesBySource.get(s.source) || []"
          :key="t.game_id"
          class="chip game-chip mono"
        >
          {{ t.game_id }}
          <button
            type="button"
            class="game-remove"
            :disabled="busy === `game:${s.source}`"
            @click="removeGame(s, t)"
          >×</button>
        </span>
        <button
          type="button"
          class="chip mini-btn"
          :disabled="!s.enabled"
          @click="openAddGame(s)"
        >+ 游戏</button>
      </div>

        <div v-if="s.credential_id" class="cred-row">
          <span class="faint">凭据只写不回显明文</span>
          <button type="button" class="chip mini-btn" @click="openCredential(s)">编辑凭据</button>
        </div>
      </div>
    </div>

    <div v-if="leaderMode" class="leader-proxy">
      <span class="faint">Leader 代理池</span>
      <button
        v-if="proxyError"
        type="button"
        class="chip warn"
        title="点击重试"
        @click="loadProxy"
      >
        代理池状态读取失败
      </button>
      <span v-else class="chip" :class="{ warn: !proxy?.configured }">
        {{ proxy?.configured ? '已配置' : '未配置 api_url' }}
      </span>
      <span v-if="Number(proxy?.cooldown_until || 0) > Date.now() / 1000" class="chip warn">
        冷却中
      </span>
      <label class="faint">
        兜底
        <select v-model="proxyFallback" :disabled="proxyBusy">
          <option value="direct">直连</option>
          <option value="static">静态代理</option>
          <option value="raise">拒绝直连</option>
        </select>
      </label>
      <button
        type="button"
        class="switch-btn"
        :class="{ on: proxy?.enabled }"
        role="switch"
        :aria-checked="Boolean(proxy?.enabled)"
        :disabled="proxyBusy || !proxy?.configured"
        @click="saveProxy({ enabled: !proxy?.enabled })"
      >
        <span class="switch-knob" />
      </button>
      <button type="button" class="chip mini-btn" :disabled="proxyBusy" @click="refreshRuntime">
        刷新 runtime
      </button>
      <span v-if="proxy?.last_error" class="faint">{{ proxy.last_error }}</span>
    </div>
    <div v-else class="leader-proxy faint">代理池由 leader 管理</div>

    <Teleport to="body">
      <div v-if="addSource" class="modal-mask" @click.self="addSource = null">
        <div class="modal-card">
          <h3>添加游戏 · {{ addSource.name }}</h3>
          <input v-model="addGameId" class="mono" placeholder="游戏 ID" @keyup.enter="submitGame" />
          <div class="modal-actions">
            <button type="button" class="chip" @click="addSource = null">取消</button>
            <button
              type="button"
              class="btn-gold"
              :disabled="!addGameId.trim() || busy === `game:${addSource.source}`"
              @click="submitGame"
            >添加</button>
          </div>
        </div>
      </div>

      <div v-if="credSource" class="modal-mask" @click.self="closeCredential">
        <div class="modal-card">
          <h3>来源凭据 · {{ credSource.name }}</h3>
          <p v-if="credLoading" class="faint">读取凭据状态…</p>
          <p v-else class="faint">
            已配置：cookie {{ credStatus?.cookie_configured ? '是' : '否' }} ·
            refresh_token {{ credStatus?.refresh_token_configured ? '是' : '否' }} ·
            v{{ credStatus?.version ?? 0 }}
          </p>
          <input
            v-model="credCookie"
            type="password"
            placeholder="cookie（留空保持不变）"
            :disabled="credLoading || credSubmitting"
          />
          <input
            v-model="credRefresh"
            type="password"
            placeholder="refresh_token（留空保持不变）"
            :disabled="credLoading || credSubmitting"
          />
          <div class="modal-actions">
            <button
              type="button"
              class="chip"
              :disabled="credLoading || credSubmitting"
              @click="closeCredential"
            >取消</button>
            <button
              type="button"
              class="chip"
              :disabled="credLoading || credSubmitting"
              @click="clearCredential"
            >清空凭据</button>
            <button
              type="button"
              class="btn-gold"
              :disabled="credLoading || credSubmitting"
              @click="saveCredential"
            >保存</button>
          </div>
        </div>
      </div>
    </Teleport>
  </BaseModal>
</template>

<style scoped>
.catalog-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 16px;
  margin-bottom: 16px;
}
.catalog-head h2 {
  margin: 2px 0 4px;
  font-size: 18px;
  display: flex;
  align-items: center;
  gap: 8px;
}
.catalog-head p {
  margin: 0;
  font-size: 12.5px;
}
.source-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.source-row {
  border: 1px solid var(--line);
  border-radius: var(--radius-sm);
  background: var(--surface-2);
  padding: 12px 14px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.source-head,
.game-list,
.cred-row,
.leader-proxy {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}
.source-dot {
  width: 9px;
  height: 9px;
  border-radius: 50%;
  background: var(--gold);
}
.game-chip {
  display: inline-flex;
  gap: 6px;
  align-items: center;
}
.game-remove {
  border: 0;
  background: transparent;
  color: var(--muted);
  cursor: pointer;
}
.game-remove:disabled {
  cursor: not-allowed;
  opacity: 0.5;
}
.mini-btn {
  height: 26px;
  padding: 0 9px;
  font-size: 12px;
}
.chip.warn {
  color: var(--orange);
  border-color: var(--orange-soft);
  background: var(--orange-soft);
}
.leader-proxy {
  margin-top: 14px;
  border-top: 1px solid var(--line);
  padding-top: 12px;
}
.leader-proxy select {
  margin-left: 6px;
  height: 26px;
  padding: 0 8px;
  border-radius: var(--radius-xs);
  border: 1px solid var(--line);
  background: var(--surface-2);
  font-size: 12px;
}
.switch-btn {
  position: relative;
  width: 40px;
  height: 22px;
  border-radius: 999px;
  border: 1px solid var(--line-strong);
  background: rgba(148, 163, 184, 0.22);
  cursor: pointer;
  flex: none;
  transition: background 180ms var(--ease), border-color 180ms var(--ease);
}
.switch-btn.on {
  background: var(--green);
  border-color: var(--green);
}
.switch-btn:disabled {
  cursor: not-allowed;
  opacity: 0.5;
}
.switch-knob {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: #ffffff;
  transition: transform 180ms var(--ease);
}
.switch-btn.on .switch-knob {
  transform: translateX(18px);
}
.modal-mask {
  position: fixed;
  inset: 0;
  background: rgba(3, 8, 12, 0.72);
  display: grid;
  place-items: center;
  z-index: calc(var(--z-modal) + 1);
}
.modal-card {
  width: min(420px, 92vw);
  background: var(--panel, var(--surface-solid));
  border: 1px solid var(--line);
  padding: 20px;
  display: flex;
  flex-direction: column;
  gap: 12px;
  border-radius: var(--radius-md);
}
.modal-card h3 {
  margin: 0;
  font-size: 15px;
}
.modal-card p {
  margin: 0;
  font-size: 12.5px;
}
.modal-card input {
  height: 36px;
  padding: 0 10px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--line);
  background: var(--surface-2);
  font-size: 13px;
}
.modal-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}
</style>
