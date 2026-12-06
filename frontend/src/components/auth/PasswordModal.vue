<script setup lang="ts">
import { reactive, shallowRef, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import { authApi } from '@/api'
import { useAppStore } from '@/stores/app'

const app = useAppStore()
const form = reactive({ oldPassword: '', newPassword: '', confirmPassword: '' })
const errMsg = shallowRef('')
const submitting = shallowRef(false)

watch(
  () => app.passwordModalOpen,
  (open) => {
    if (open) {
      form.oldPassword = ''
      form.newPassword = ''
      form.confirmPassword = ''
      errMsg.value = ''
    }
  },
)

async function onSubmit(): Promise<void> {
  errMsg.value = ''
  if (form.newPassword !== form.confirmPassword) {
    errMsg.value = '两次输入的新密码不一致'
    return
  }
  submitting.value = true
  try {
    await authApi.changePassword({
      old_password: form.oldPassword,
      new_password: form.newPassword,
    })
    app.notify('密码已修改，会话已刷新', 'ok')
    app.passwordModalOpen = false
  } catch (e) {
    errMsg.value = e instanceof Error ? e.message : '修改失败'
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <BaseModal
    :open="app.passwordModalOpen"
    max-width="440px"
    aria-label="修改登录密码"
    @close="app.passwordModalOpen = false"
  >
    <div class="section-title">
      <span>修改我的登录密码</span>
      <button
        type="button"
        class="chip close-btn"
        @click="app.passwordModalOpen = false"
      >
        关闭
      </button>
    </div>

    <form class="pwd-form" @submit.prevent="onSubmit">
      <label class="ctl">
        <span>当前密码</span>
        <input v-model="form.oldPassword" type="password" required autocomplete="current-password" />
      </label>
      <label class="ctl">
        <span>新密码（至少 6 位）</span>
        <input
          v-model="form.newPassword"
          type="password"
          required
          minlength="6"
          autocomplete="new-password"
        />
      </label>
      <label class="ctl">
        <span>确认新密码</span>
        <input
          v-model="form.confirmPassword"
          type="password"
          required
          minlength="6"
          autocomplete="new-password"
        />
      </label>
      <div v-if="errMsg" class="err-box">{{ errMsg }}</div>
      <button type="submit" class="btn-gold submit-btn" :disabled="submitting">
        {{ submitting ? '提交中…' : '确认修改' }}
      </button>
    </form>
  </BaseModal>
</template>

<style scoped>
.close-btn {
  margin-left: auto;
}
.pwd-form {
  display: flex;
  flex-direction: column;
  gap: 14px;
  margin-top: 14px;
}
.err-box {
  padding: 9px 12px;
  border-radius: var(--radius-xs);
  background: var(--red-soft);
  color: var(--red);
  font-size: 12.5px;
}
.submit-btn {
  width: 100%;
  height: 38px;
}
</style>
