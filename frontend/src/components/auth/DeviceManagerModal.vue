<script setup lang="ts">
import { shallowRef, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import ReauthDialog from '@/components/auth/ReauthDialog.vue'
import { authApi } from '@/api'
import { useAppStore } from '@/stores/app'
import type { UserDevice } from '@/types/api'
import { currentDeviceId, defaultDeviceLabel } from '@/utils/device'
import { fmtUtcCst } from '@/utils/format'

const props = defineProps<{
  open: boolean
}>()

const emit = defineEmits<{
  close: []
}>()

const app = useAppStore()
const devices = shallowRef<UserDevice[]>([])
const loading = shallowRef(false)
const busy = shallowRef(false)
const errMsg = shallowRef('')
const label = shallowRef(defaultDeviceLabel())
const reauthOpen = shallowRef(false)
const pendingAction = shallowRef<'approve' | number | null>(null)

watch(
  () => props.open,
  (open) => {
    if (!open) return
    errMsg.value = ''
    void loadDevices()
  },
)

async function loadDevices(): Promise<void> {
  loading.value = true
  try {
    const res = await authApi.devices()
    devices.value = res.items
  } catch (e) {
    errMsg.value = e instanceof Error ? e.message : '无法读取设备列表'
  } finally {
    loading.value = false
  }
}

function fmtTime(value: string): string {
  return value ? fmtUtcCst(value, { year: true }) : '—'
}

function requestApprove(): void {
  errMsg.value = ''
  pendingAction.value = 'approve'
  reauthOpen.value = true
}

function requestRevoke(deviceRecordId: number): void {
  errMsg.value = ''
  pendingAction.value = deviceRecordId
  reauthOpen.value = true
}

function closeReauth(): void {
  reauthOpen.value = false
  pendingAction.value = null
}

async function onGranted(reauthToken: string): Promise<void> {
  const action = pendingAction.value
  reauthOpen.value = false
  pendingAction.value = null
  if (action === null) return
  busy.value = true
  try {
    if (action === 'approve') {
      await authApi.approveDevice(
        { device_id: currentDeviceId(), label: label.value.trim() },
        reauthToken,
      )
      app.notify('当前浏览器已批准', 'ok')
    } else {
      await authApi.revokeDevice(action, reauthToken)
      app.notify('设备已撤销', 'ok')
    }
    await loadDevices()
  } catch (e) {
    errMsg.value = e instanceof Error ? e.message : '操作失败'
  } finally {
    busy.value = false
  }
}

function onClose(): void {
  if (reauthOpen.value) return
  emit('close')
}
</script>

<template>
  <BaseModal :open="open" max-width="620px" aria-label="设备管理" @close="onClose">
    <div class="section-title">
      <span>设备管理</span>
      <button type="button" class="chip close-btn" @click="onClose">关闭</button>
    </div>
    <p class="faint note">
      浏览器使用本地生成的设备标识注册；批准新设备或撤销设备都需要二次验证。
    </p>

    <div class="approve-row">
      <input v-model="label" maxlength="80" placeholder="设备名称（可选）" />
      <button type="button" class="btn-gold" :disabled="busy" @click="requestApprove">
        批准当前浏览器
      </button>
    </div>

    <div v-if="errMsg" class="err-box">{{ errMsg }}</div>

    <div class="device-list">
      <div v-if="loading" class="faint">加载中…</div>
      <div v-else-if="!devices.length" class="faint">还没有已批准设备</div>
      <div
        v-for="d in devices"
        :key="d.id"
        class="device-row"
        :class="{ revoked: Boolean(d.revoked_at) }"
      >
        <div class="device-main">
          <span class="device-label">{{ d.label }}</span>
          <span class="faint mono device-meta">
            创建 {{ fmtTime(d.created_at) }} · 最近 {{ fmtTime(d.last_seen_at) }}
          </span>
        </div>
        <span v-if="d.revoked_at" class="pill">已撤销</span>
        <button
          v-else
          type="button"
          class="chip danger mini-btn"
          :disabled="busy"
          @click="requestRevoke(d.id)"
        >
          撤销
        </button>
      </div>
    </div>

    <ReauthDialog
      :open="reauthOpen"
      scope="device-manage"
      title="设备管理验证"
      @close="closeReauth"
      @granted="onGranted"
    />
  </BaseModal>
</template>

<style scoped>
.close-btn {
  margin-left: auto;
}
.note {
  margin-top: 10px;
}
.approve-row {
  display: flex;
  gap: 10px;
  margin-top: 14px;
}
.approve-row input {
  flex: 1;
  min-width: 0;
  height: 36px;
  padding: 0 12px;
  border: 1px solid var(--line);
  border-radius: var(--radius-xs);
  background: var(--surface-2);
  color: var(--text);
}
.err-box {
  margin-top: 12px;
  padding: 9px 12px;
  border-radius: var(--radius-xs);
  background: var(--red-soft);
  color: var(--red);
  font-size: 12.5px;
}
.device-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin-top: 16px;
}
.device-row {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 10px 12px;
  border: 1px solid var(--line);
  border-radius: var(--radius-xs);
  background: var(--surface-2);
}
.device-row.revoked {
  opacity: 0.6;
}
.device-main {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.device-label {
  font-size: 13px;
  font-weight: 600;
}
.device-meta {
  font-size: 11.5px;
}
.mini-btn {
  margin-left: auto;
}
</style>
