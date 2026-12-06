<script setup lang="ts">
import { shallowRef, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import { authApi } from '@/api'
import { useAuthStore } from '@/stores/auth'

const props = withDefaults(
  defineProps<{
    open: boolean
    scope: string
    title?: string
  }>(),
  { title: '再次验证' },
)

const emit = defineEmits<{
  close: []
  granted: [reauthToken: string]
}>()

const auth = useAuthStore()
const secret = shallowRef('')
const errMsg = shallowRef('')
const submitting = shallowRef(false)

watch(
  () => props.open,
  (open) => {
    if (!open) return
    secret.value = ''
    errMsg.value = ''
  },
)

async function onSubmit(): Promise<void> {
  errMsg.value = ''
  const value = secret.value.trim()
  if (!value) {
    errMsg.value = auth.totpEnabled ? '请输入动态验证码' : '请输入登录密码'
    return
  }
  submitting.value = true
  try {
    const res = await authApi.reauth(
      auth.totpEnabled
        ? { scope: props.scope, code: value }
        : { scope: props.scope, password: value },
    )
    secret.value = ''
    emit('granted', res.reauth_token)
  } catch (e) {
    errMsg.value = e instanceof Error ? e.message : '验证失败'
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <BaseModal :open="open" max-width="400px" :aria-label="title" @close="emit('close')">
    <div class="section-title">
      <span>{{ title }}</span>
      <button type="button" class="chip close-btn" @click="emit('close')">关闭</button>
    </div>
    <p class="faint note">
      {{
        auth.totpEnabled
          ? '该操作属于高危操作，请输入验证器中的动态验证码确认。'
          : '该操作属于高危操作，请输入当前登录密码确认。'
      }}
    </p>
    <form class="reauth-form" @submit.prevent="onSubmit">
      <label class="ctl">
        <span>{{ auth.totpEnabled ? '动态验证码' : '登录密码' }}</span>
        <input
          v-model="secret"
          :type="auth.totpEnabled ? 'text' : 'password'"
          :inputmode="auth.totpEnabled ? 'numeric' : undefined"
          :maxlength="auth.totpEnabled ? 6 : undefined"
          :autocomplete="auth.totpEnabled ? 'one-time-code' : 'current-password'"
          :placeholder="auth.totpEnabled ? '000000' : '请输入密码'"
          :class="{ mono: auth.totpEnabled }"
          autofocus
        />
      </label>
      <div v-if="errMsg" class="err-box">{{ errMsg }}</div>
      <button type="submit" class="btn-gold submit-btn" :disabled="submitting">
        {{ submitting ? '验证中…' : '确认' }}
      </button>
    </form>
  </BaseModal>
</template>

<style scoped>
.close-btn {
  margin-left: auto;
}
.note {
  margin-top: 10px;
}
.reauth-form {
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
