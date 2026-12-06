<script setup lang="ts">
import { shallowRef } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import ReauthDialog from '@/components/auth/ReauthDialog.vue'
import { authApi } from '@/api'
import { useAppStore } from '@/stores/app'
import { useAuthStore } from '@/stores/auth'
import { currentDeviceId, defaultDeviceLabel } from '@/utils/device'

const auth = useAuthStore()
const app = useAppStore()
const reauthOpen = shallowRef(false)
const submitting = shallowRef(false)
const errMsg = shallowRef('')

function requestApproval(): void {
  errMsg.value = ''
  reauthOpen.value = true
}

function closeReauth(): void {
  reauthOpen.value = false
}

async function onGranted(reauthToken: string): Promise<void> {
  reauthOpen.value = false
  submitting.value = true
  errMsg.value = ''
  try {
    await authApi.approveDevice(
      { device_id: currentDeviceId(), label: defaultDeviceLabel() },
      reauthToken,
    )
    app.notify('设备已批准，正在重新加载', 'ok')
    window.location.reload()
  } catch (e) {
    errMsg.value = e instanceof Error ? e.message : '设备批准失败'
  } finally {
    submitting.value = false
  }
}

function onClose(): void {
  if (reauthOpen.value) return
  auth.closeDeviceApproval()
}
</script>

<template>
  <BaseModal
    :open="auth.deviceApprovalOpen"
    max-width="440px"
    aria-label="新设备批准"
    @close="onClose"
  >
    <div class="section-title">
      <span>新设备需要批准</span>
      <button type="button" class="chip close-btn" @click="onClose">关闭</button>
    </div>
    <p class="faint note">
      当前浏览器尚未被该账号批准。完成二次验证并批准后，才能继续访问控制台数据。
    </p>
    <div v-if="errMsg" class="err-box">{{ errMsg }}</div>
    <button type="button" class="btn-gold submit-btn" :disabled="submitting" @click="requestApproval">
      {{ submitting ? '批准中…' : '批准当前浏览器' }}
    </button>

    <ReauthDialog
      :open="reauthOpen"
      scope="device-manage"
      title="批准新设备"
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
.err-box {
  margin-top: 12px;
  padding: 9px 12px;
  border-radius: var(--radius-xs);
  background: var(--red-soft);
  color: var(--red);
  font-size: 12.5px;
}
.submit-btn {
  width: 100%;
  height: 38px;
  margin-top: 16px;
}
</style>
