<script setup lang="ts">
import { computed, onMounted, shallowRef } from 'vue'
import DeviceManagerModal from '@/components/auth/DeviceManagerModal.vue'
import IosSegmented from '@/components/common/IosSegmented.vue'
import { requestReauth } from '@/auth/reauth'
import { clusterApi } from '@/api'
import { usePolling } from '@/composables/usePolling'
import { useAppStore } from '@/stores/app'
import { useAuthStore } from '@/stores/auth'
import type { BackupItem, BackupProgress, UpdateState } from '@/types/api'
import { fmtSize, fmtUtcCst } from '@/utils/format'

const app = useAppStore()
const auth = useAuthStore()
const deviceModalOpen = shallowRef(false)
const settingsTab = shallowRef<'general' | 'data'>('general')
const SETTINGS_TABS = [
  { value: 'general', label: '常规与安全' },
  { value: 'data', label: '代理与备份' },
] as const

const windowDays = shallowRef(30)
const savingWindow = shallowRef(false)
const dailyBudget = shallowRef(2000)
const savingBudget = shallowRef(false)

const backups = shallowRef<BackupItem[]>([])
const creatingBackup = shallowRef(false)
const backupJob = shallowRef<BackupProgress | null>(null)
const confirmDeleteBackup = shallowRef<string | null>(null)
const BACKUP_STAGE_TEXT: Record<string, string> = {
  snapshot: '生成快照',
  verify: '校验快照',
  compress: '压缩中',
  done: '完成',
  failed: '失败',
}
const backupStageText = computed(() => {
  const job = backupJob.value
  if (!job) return '准备中…'
  return `${BACKUP_STAGE_TEXT[job.stage] || job.stage} ${job.percent}%`
})

const release = shallowRef<UpdateState | null>(null)
const triggeringUpdate = shallowRef(false)

const roleText = computed(() => (auth.user?.role === 'admin' ? '管理员' : '成员'))

async function loadSettings(): Promise<void> {
  try {
    const s = await clusterApi.settings()
    windowDays.value = s.query_window_days || 30
    dailyBudget.value = s.daily_proxy_budget ?? 2000
  } catch {
    /* keep defaults */
  }
}

async function onSaveWindow(): Promise<void> {
  savingWindow.value = true
  try {
    const s = await clusterApi.saveSettings(windowDays.value)
    windowDays.value = s.query_window_days
    app.notify('查询窗口已保存', 'ok')
  } catch (e) {
    app.notify(`保存失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  } finally {
    savingWindow.value = false
  }
}

async function onSaveBudget(): Promise<void> {
  savingBudget.value = true
  try {
    const s = await clusterApi.saveSettings(windowDays.value, dailyBudget.value)
    dailyBudget.value = s.daily_proxy_budget
    app.notify('每日代理预算已保存', 'ok')
  } catch (e) {
    app.notify(`保存失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  } finally {
    savingBudget.value = false
  }
}

async function refreshBackups(): Promise<void> {
  try {
    backups.value = (await clusterApi.backups()).items || []
  } catch {
    backups.value = []
  }
}

async function onCreateBackup(): Promise<void> {
  creatingBackup.value = true
  try {
    await clusterApi.createBackup()
    for (let attempt = 0; attempt < 240; attempt += 1) {
      const job = await clusterApi.backupStatus()
      backupJob.value = job
      if (!job.running) break
      await new Promise((resolve) => setTimeout(resolve, 500))
    }
    const job = backupJob.value
    if (job?.running) throw new Error('备份仍在后台执行，请稍后刷新查看')
    if (job?.error) throw new Error(job.error)
    app.notify(`备份完成 · ${fmtSize(job?.size ?? 0)}`, 'ok')
    await refreshBackups()
  } catch (e) {
    app.notify(`备份失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  } finally {
    creatingBackup.value = false
  }
}

async function onDeleteBackup(name: string): Promise<void> {
  if (confirmDeleteBackup.value !== name) {
    confirmDeleteBackup.value = name
    window.setTimeout(() => {
      if (confirmDeleteBackup.value === name) confirmDeleteBackup.value = null
    }, 4000)
    return
  }
  confirmDeleteBackup.value = null
  try {
    await clusterApi.deleteBackup(name)
    app.notify(`已删除备份 ${name}`, 'ok')
    await refreshBackups()
  } catch (e) {
    app.notify(`删除失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  }
}

async function onDownloadBackup(name: string): Promise<void> {
  try {
    const grant = await requestReauth('backup-download', '下载备份')
    await clusterApi.downloadBackup(name, grant)
  } catch (e) {
    if (e instanceof Error && e.message === '已取消') return
    app.notify(`下载失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  }
}

async function loadRelease(): Promise<void> {
  try {
    release.value = await clusterApi.clusterUpdates()
  } catch {
    release.value = null
  }
}

async function onTriggerUpdate(target: 'canary' | 'all'): Promise<void> {
  triggeringUpdate.value = true
  try {
    const grant = await requestReauth('ota-push', '推送更新')
    await clusterApi.triggerUpdate(target, grant)
    app.notify(target === 'canary' ? '已推送金丝雀更新' : '已推送全量更新', 'ok')
    await loadRelease()
  } catch (e) {
    if (e instanceof Error && e.message === '已取消') return
    app.notify(`推送失败：${e instanceof Error ? e.message : String(e)}`, 'err')
  } finally {
    triggeringUpdate.value = false
  }
}

onMounted(async () => {
  await Promise.all([loadSettings(), refreshBackups(), loadRelease()])
})

usePolling(
  async () => {
    if (creatingBackup.value) return
    await refreshBackups()
  },
  { intervalMs: 30_000, immediate: false },
)
</script>

<template>
  <section class="page settings-page">
    <header class="settings-head">
      <div>
        <h1>设置</h1>
        <p class="faint">账户、目录与运维参数</p>
      </div>
      <IosSegmented v-model="settingsTab" :options="SETTINGS_TABS" aria-label="设置分区" />
    </header>

    <template v-if="settingsTab === 'general'">
      <article class="card settings-card">
        <h2>账户</h2>
        <div class="row">
          <span class="faint">用户名</span>
          <b>{{ auth.user?.username || '—' }}</b>
        </div>
        <div class="row">
          <span class="faint">角色</span>
          <b>{{ roleText }}</b>
        </div>
        <div class="row">
          <span class="faint">双因素认证</span>
          <b>{{ auth.totpEnabled ? '已启用' : '未启用' }}</b>
        </div>
        <div class="actions">
          <button type="button" class="btn" @click="app.passwordModalOpen = true">修改密码</button>
          <button type="button" class="btn" @click="deviceModalOpen = true">登录设备</button>
        </div>
      </article>

      <article class="card settings-card">
        <h2>外观</h2>
        <div class="row">
          <span class="faint">主题</span>
          <button type="button" class="btn" @click="app.toggleTheme()">
            {{ app.theme === 'dark' ? '切换为浅色' : '切换为深色' }}
          </button>
        </div>
      </article>

      <article class="card settings-card">
        <h2>目录查询窗口</h2>
        <p class="faint">统计与列表默认回看的天数（1–365）。</p>
        <div class="inline-form">
          <input v-model.number="windowDays" type="number" min="1" max="365" />
          <button type="button" class="btn-primary" :disabled="savingWindow" @click="onSaveWindow">
            保存
          </button>
        </div>
      </article>

      <article class="card settings-card">
        <h2>发布与更新</h2>
        <div class="row">
          <span class="faint">当前版本</span>
          <b>{{ release?.version || '—' }}</b>
        </div>
        <div class="row">
          <span class="faint">更新状态</span>
          <b>{{ release?.status || '—' }}</b>
        </div>
        <div class="actions">
          <button
            type="button"
            class="btn"
            :disabled="triggeringUpdate"
            @click="onTriggerUpdate('canary')"
          >
            金丝雀推送
          </button>
          <button
            type="button"
            class="btn"
            :disabled="triggeringUpdate"
            @click="onTriggerUpdate('all')"
          >
            全量推送
          </button>
        </div>
      </article>
    </template>

    <template v-else>
      <article class="card settings-card">
        <h2>每日代理预算</h2>
        <p class="faint">按上海自然日统计的 IP 提取上限（0 表示不限制）。</p>
        <div class="inline-form">
          <input v-model.number="dailyBudget" type="number" min="0" max="1000000" />
          <button type="button" class="btn-primary" :disabled="savingBudget" @click="onSaveBudget">
            保存
          </button>
        </div>
      </article>

      <article class="card settings-card">
        <h2>备份</h2>
        <div class="actions">
          <button type="button" class="btn-primary" :disabled="creatingBackup" @click="onCreateBackup">
            {{ creatingBackup ? backupStageText : '创建备份' }}
          </button>
          <button type="button" class="btn" @click="refreshBackups">刷新</button>
        </div>
        <table v-if="backups.length" class="data-table">
          <thead>
            <tr>
              <th>文件</th>
              <th>大小</th>
              <th>时间</th>
              <th />
            </tr>
          </thead>
          <tbody>
            <tr v-for="item in backups" :key="item.name">
              <td class="mono">{{ item.name }}</td>
              <td>{{ fmtSize(item.size) }}</td>
              <td>{{ fmtUtcCst(item.created_at) }}</td>
              <td class="row-actions">
                <button type="button" class="btn-mini" @click="onDownloadBackup(item.name)">
                  下载
                </button>
                <button type="button" class="btn-mini danger" @click="onDeleteBackup(item.name)">
                  {{ confirmDeleteBackup === item.name ? '确认删除？' : '删除' }}
                </button>
              </td>
            </tr>
          </tbody>
        </table>
        <p v-else class="faint">暂无备份。</p>
      </article>
    </template>

    <DeviceManagerModal :open="deviceModalOpen" @close="deviceModalOpen = false" />
  </section>
</template>

<style scoped>
.settings-page {
  display: flex;
  flex-direction: column;
  gap: 16px;
}
.settings-head {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 16px;
  flex-wrap: wrap;
}
.settings-head h1 {
  margin: 0 0 4px;
  font-size: 24px;
}
.settings-card {
  padding: 20px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.settings-card h2 {
  margin: 0;
  font-size: 17px;
}
.row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}
.actions,
.inline-form {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}
.inline-form input {
  width: 140px;
  padding: 8px 10px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
}
.data-table {
  width: 100%;
  border-collapse: collapse;
}
.data-table th,
.data-table td {
  text-align: left;
  padding: 8px 10px;
  border-bottom: 1px solid var(--line);
}
.row-actions {
  display: flex;
  gap: 8px;
}
.btn-mini {
  padding: 5px 10px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  cursor: pointer;
}
.btn-mini.danger {
  color: var(--red, #e11d48);
}
</style>
