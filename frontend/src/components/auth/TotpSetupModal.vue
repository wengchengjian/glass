<script setup lang="ts">
import { computed, reactive, shallowRef, watch } from 'vue'
import QRCode from 'qrcode'
import BaseModal from '@/components/common/BaseModal.vue'
import { authApi } from '@/api'
import { ApiError } from '@/api/client'
import { useAppStore } from '@/stores/app'
import { useAuthStore } from '@/stores/auth'
import type { TotpSetupResponse } from '@/types/api'

const auth = useAuthStore()
const app = useAppStore()

const loading = shallowRef(false)
const submitting = shallowRef(false)
const errMsg = shallowRef('')
const setup = shallowRef<TotpSetupResponse | null>(null)
const recoveryCodes = shallowRef<string[]>([])
const qrDataUrl = shallowRef('')
const form = reactive({ code: '' })

const forced = computed(() => auth.totpSetupRequired)

watch(
  () => auth.totpSetupOpen,
  (open) => {
    if (!open) return
    form.code = ''
    errMsg.value = ''
    setup.value = null
    recoveryCodes.value = []
    qrDataUrl.value = ''
    void loadSetup()
  },
)

async function loadSetup(): Promise<void> {
  loading.value = true
  try {
    setup.value = await authApi.totpSetup()
    qrDataUrl.value = await QRCode.toDataURL(setup.value.otpauth_url, {
      margin: 1,
      width: 220,
      errorCorrectionLevel: 'M',
    }).catch(() => '')
  } catch (e) {
    if (e instanceof ApiError && e.status === 409) {
      await auth.refreshUser().catch(() => undefined)
      auth.finishTotpSetup()
      app.notify('两步验证已开启', 'info')
      return
    }
    errMsg.value = e instanceof Error ? e.message : '无法开始 TOTP 绑定'
  } finally {
    loading.value = false
  }
}

async function onSubmit(): Promise<void> {
  errMsg.value = ''
  const code = form.code.trim()
  if (!/^\d{6}$/.test(code)) {
    errMsg.value = '请输入 6 位动态验证码'
    return
  }
  submitting.value = true
  try {
    const res = await authApi.totpConfirm({ code })
    if (res.recovery_codes?.length) {
      recoveryCodes.value = res.recovery_codes
      return
    }
    await finishEnrollment()
  } catch (e) {
    errMsg.value = e instanceof Error ? e.message : '验证失败'
  } finally {
    submitting.value = false
  }
}

async function finishEnrollment(): Promise<void> {
  await auth.refreshUser().catch(() => undefined)
  const wasForced = forced.value
  recoveryCodes.value = []
  auth.finishTotpSetup()
  app.notify('两步验证已开启', 'ok')
  if (wasForced) {
    window.location.reload()
  }
}
</script>

<template>
  <BaseModal
    :open="auth.totpSetupOpen"
    max-width="480px"
    aria-label="两步验证设置"
    @close="auth.closeTotpSetup()"
  >
    <div class="section-title">
      <span>两步验证（TOTP）</span>
      <button
        v-if="!forced"
        type="button"
        class="chip close-btn"
        @click="auth.closeTotpSetup()"
      >
        关闭
      </button>
    </div>

    <div v-if="forced" class="warn-box">
      管理员账号必须完成两步验证后才能继续使用控制台。
    </div>

    <template v-if="recoveryCodes.length">
      <div class="warn-box">
        恢复码只显示这一次。请离线保存；每个恢复码可在丢失验证器时登录一次。
      </div>
      <div class="recovery-grid">
        <code v-for="code in recoveryCodes" :key="code" class="mono">{{ code }}</code>
      </div>
      <button type="button" class="btn-gold submit-btn" @click="finishEnrollment">
        我已保存，继续
      </button>
    </template>

    <div v-else-if="loading" class="faint loading-line">正在生成绑定密钥…</div>

    <template v-else-if="setup">
      <p class="faint note">
        用验证器 App（Google Authenticator、Microsoft Authenticator、1Password 等）扫描二维码；
        无法扫码时可在下方手动输入密钥。
      </p>
      <div v-if="qrDataUrl" class="qr-box">
        <img :src="qrDataUrl" alt="TOTP 绑定二维码" class="qr-image" />
      </div>
      <div class="secret-box">
        <code class="secret mono">{{ setup.secret }}</code>
        <a class="otpauth-link" :href="setup.otpauth_url">在验证器中打开</a>
      </div>

      <form class="totp-form" @submit.prevent="onSubmit">
        <label class="ctl">
          <span>验证器生成的 6 位验证码</span>
          <input
            v-model="form.code"
            inputmode="numeric"
            autocomplete="one-time-code"
            maxlength="6"
            placeholder="000000"
            class="mono code-input"
            autofocus
          />
        </label>
        <div v-if="errMsg" class="err-box">{{ errMsg }}</div>
        <button type="submit" class="btn-gold submit-btn" :disabled="submitting">
          {{ submitting ? '验证中…' : '验证并开启' }}
        </button>
      </form>
      <p class="faint note">
        密钥只会显示这一次，请立即添加到验证器。开启后，登录与高危操作都将校验动态验证码。
      </p>
    </template>

    <div v-else-if="errMsg" class="err-box">{{ errMsg }}</div>
  </BaseModal>
</template>

<style scoped>
.close-btn {
  margin-left: auto;
}
.warn-box {
  margin-top: 14px;
  padding: 10px 12px;
  border-radius: var(--radius-xs);
  background: var(--gold-soft);
  color: var(--gold-bright);
  font-size: 12.5px;
}
.loading-line {
  margin-top: 16px;
}
.note {
  margin: 12px 0 0;
}
.qr-box {
  display: flex;
  justify-content: center;
  margin-top: 14px;
  padding: 12px;
  border-radius: var(--radius-xs);
  background: #fff;
  border: 1px solid var(--line);
}
.qr-image {
  width: 220px;
  height: 220px;
  image-rendering: pixelated;
}
.secret-box {
  display: flex;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
  margin-top: 12px;
  padding: 12px 14px;
  border: 1px solid var(--line);
  border-radius: var(--radius-xs);
  background: var(--surface-2);
}
.secret {
  font-size: 15px;
  letter-spacing: 0.06em;
  user-select: all;
  word-break: break-all;
}
.otpauth-link {
  margin-left: auto;
  font-size: 12.5px;
  color: var(--gold-bright);
}
.totp-form {
  display: flex;
  flex-direction: column;
  gap: 14px;
  margin-top: 16px;
}
.code-input {
  text-align: center;
  font-size: 20px;
  letter-spacing: 0.4em;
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
.recovery-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 8px;
  margin: 14px 0;
}
.recovery-grid code {
  padding: 8px 10px;
  border: 1px solid var(--line);
  border-radius: var(--radius-xs);
  background: var(--surface-2);
  text-align: center;
  user-select: all;
}
</style>
