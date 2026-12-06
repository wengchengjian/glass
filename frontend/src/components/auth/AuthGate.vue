<script setup lang="ts">
import { nextTick, onMounted, reactive, shallowRef } from 'vue'
import BrandMark from '@/components/common/BrandMark.vue'
import IosSegmented from '@/components/common/IosSegmented.vue'
import { ApiError } from '@/api/client'
import { useAuthStore } from '@/stores/auth'
import { useAppStore } from '@/stores/app'

const auth = useAuthStore()
const app = useAppStore()

const mode = shallowRef<'login' | 'register'>('login')
const submitting = shallowRef(false)
const errMsg = shallowRef('')
const totpHint = shallowRef('')
const totpInput = shallowRef<HTMLInputElement | null>(null)

const MODE_OPTIONS = [
  { value: 'login', label: '账号登录' },
  { value: 'register', label: '邀请码注册' },
] as const

const bootForm = reactive({ username: '', displayName: '', password: '', password2: '' })
const loginForm = reactive({ username: '', password: '', totpCode: '' })
const regForm = reactive({ inviteCode: '', username: '', displayName: '', password: '', password2: '' })

onMounted(() => {
  const urlInvite = new URLSearchParams(window.location.search).get('invite')
  if (urlInvite && !auth.needsBootstrap) {
    mode.value = 'register'
    regForm.inviteCode = urlInvite.trim().toUpperCase()
  }
  if (auth.sessionHint) {
    errMsg.value = auth.sessionHint
  }
})

function onModeChange(next: 'login' | 'register'): void {
  mode.value = next
  totpHint.value = ''
  errMsg.value = ''
}

async function onBootstrap(): Promise<void> {
  errMsg.value = ''
  if (bootForm.password !== bootForm.password2) {
    errMsg.value = '两次输入的密码不一致'
    return
  }
  submitting.value = true
  try {
    await auth.bootstrap({
      username: bootForm.username.trim(),
      display_name: bootForm.displayName.trim(),
      password: bootForm.password,
    })
  } catch (e) {
    errMsg.value = e instanceof Error ? e.message : '初始化失败'
  } finally {
    submitting.value = false
  }
}

async function onLogin(): Promise<void> {
  errMsg.value = ''
  totpHint.value = ''
  submitting.value = true
  try {
    await auth.login(
      loginForm.username.trim(),
      loginForm.password,
      loginForm.totpCode.trim() || undefined,
    )
    loginForm.password = ''
    loginForm.totpCode = ''
  } catch (e) {
    if (e instanceof ApiError && e.detail === 'totp_required') {
      totpHint.value = '该账号已开启两步验证，请输入验证器中的 6 位动态验证码'
      await nextTick()
      totpInput.value?.focus()
      totpInput.value?.select()
    } else {
      errMsg.value = e instanceof Error ? e.message : '登录失败'
    }
  } finally {
    submitting.value = false
  }
}

async function onRegister(): Promise<void> {
  errMsg.value = ''
  if (regForm.password !== regForm.password2) {
    errMsg.value = '两次输入的密码不一致'
    return
  }
  submitting.value = true
  try {
    await auth.register({
      invite_code: regForm.inviteCode.trim().toUpperCase(),
      username: regForm.username.trim(),
      display_name: regForm.displayName.trim(),
      password: regForm.password,
    })
    regForm.password = ''
    regForm.password2 = ''
  } catch (e) {
    errMsg.value = e instanceof Error ? e.message : '注册失败'
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <section class="auth-gate" aria-label="登录与注册">
    <div class="auth-card card">
      <div class="auth-top">
        <BrandMark />
        <button
          type="button"
          class="theme-circle"
          aria-label="切换明暗外观"
          @click="app.toggleTheme()"
        >
          {{ app.theme === 'dark' ? '☀' : '☾' }}
        </button>
      </div>

      <template v-if="auth.needsBootstrap">
        <h1 class="auth-heading">创建管理员账号</h1>
        <p class="auth-desc">完成首次初始化后，可在后台签发邀请码管理成员权限。</p>
        <form class="auth-form" @submit.prevent="onBootstrap">
          <label class="ctl">
            <span>管理员用户名</span>
            <input
              v-model="bootForm.username"
              required
              minlength="3"
              maxlength="32"
              autocomplete="username"
              placeholder="3~32 位字母、数字或 ._-"
            />
          </label>
          <label class="ctl">
            <span>显示昵称（可选）</span>
            <input v-model="bootForm.displayName" maxlength="40" placeholder="用于页面显示" />
          </label>
          <label class="ctl">
            <span>设置密码</span>
            <input
              v-model="bootForm.password"
              type="password"
              required
              minlength="6"
              autocomplete="new-password"
              placeholder="至少 6 位字符"
            />
          </label>
          <label class="ctl">
            <span>确认密码</span>
            <input
              v-model="bootForm.password2"
              type="password"
              required
              minlength="6"
              autocomplete="new-password"
              placeholder="再次输入密码"
            />
          </label>
          <div v-if="errMsg" class="auth-error">{{ errMsg }}</div>
          <button type="submit" class="btn-primary auth-submit" :disabled="submitting">
            {{ submitting ? '初始化中…' : '完成初始化' }}
          </button>
        </form>
      </template>

      <template v-else>
        <div class="auth-seg-wrap">
          <IosSegmented
            :model-value="mode"
            :options="MODE_OPTIONS"
            aria-label="登录或注册"
            @update:model-value="onModeChange"
          />
        </div>

        <form v-if="mode === 'login'" class="auth-form" @submit.prevent="onLogin">
          <h1 class="auth-heading">欢迎回来</h1>
          <p class="auth-desc">登录以访问实时估值、捡漏榜单与采集集群。</p>
          <label class="ctl">
            <span>用户名</span>
            <input
              v-model="loginForm.username"
              required
              autocomplete="username"
              placeholder="请输入用户名"
            />
          </label>
          <label class="ctl">
            <span>密码</span>
            <input
              v-model="loginForm.password"
              type="password"
              required
              autocomplete="current-password"
              placeholder="请输入密码"
            />
          </label>
          <label class="ctl">
            <span>
              动态验证码
              <small class="ctl-note">已开启两步验证时填写</small>
            </span>
            <input
              ref="totpInput"
              v-model="loginForm.totpCode"
              inputmode="numeric"
              maxlength="8"
              autocomplete="one-time-code"
              placeholder="000000"
              class="mono"
              @input="totpHint = ''"
            />
          </label>
          <div v-if="totpHint" class="auth-hint">{{ totpHint }}</div>
          <div v-if="errMsg" class="auth-error">{{ errMsg }}</div>
          <button type="submit" class="btn-primary auth-submit" :disabled="submitting">
            {{ submitting ? '登录中…' : '登录' }}
          </button>
        </form>

        <form v-else class="auth-form" @submit.prevent="onRegister">
          <h1 class="auth-heading">邀请码注册</h1>
          <p class="auth-desc">权限等级由邀请码自动配置。</p>
          <label class="ctl">
            <span>邀请码</span>
            <input
              v-model="regForm.inviteCode"
              required
              autocomplete="off"
              placeholder="GLS-XXXX-XXXX"
              class="mono"
            />
          </label>
          <label class="ctl">
            <span>用户名</span>
            <input
              v-model="regForm.username"
              required
              minlength="3"
              maxlength="32"
              autocomplete="username"
              placeholder="3~32 位字母、数字或 ._-"
            />
          </label>
          <label class="ctl">
            <span>昵称（可选）</span>
            <input v-model="regForm.displayName" maxlength="40" placeholder="展示用昵称" />
          </label>
          <label class="ctl">
            <span>设置密码</span>
            <input
              v-model="regForm.password"
              type="password"
              required
              minlength="6"
              autocomplete="new-password"
              placeholder="至少 6 位字符"
            />
          </label>
          <label class="ctl">
            <span>确认密码</span>
            <input
              v-model="regForm.password2"
              type="password"
              required
              minlength="6"
              autocomplete="new-password"
              placeholder="再次输入密码"
            />
          </label>
          <div v-if="errMsg" class="auth-error">{{ errMsg }}</div>
          <button type="submit" class="btn-primary auth-submit" :disabled="submitting">
            {{ submitting ? '注册中…' : '验证并注册' }}
          </button>
        </form>
      </template>
    </div>
  </section>
</template>

<style scoped>
.auth-gate {
  min-height: 100dvh;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px 16px;
}
.auth-card {
  width: 100%;
  max-width: 420px;
  padding: 28px;
  border-radius: var(--radius-xl);
}
.auth-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 22px;
}
.theme-circle {
  width: 34px;
  height: 34px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--line);
  background: var(--surface-2);
  color: var(--text);
  cursor: pointer;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  transition: transform 160ms var(--spring-press);
}
.theme-circle:active {
  transform: scale(0.92);
}
.auth-seg-wrap {
  margin-bottom: 20px;
}
.auth-heading {
  margin: 0 0 4px;
  font-size: 24px;
  font-weight: 700;
  letter-spacing: -0.025em;
}
.auth-desc {
  margin: 0 0 18px;
  font-size: 13.5px;
  color: var(--muted);
}
.auth-form {
  display: flex;
  flex-direction: column;
  gap: 13px;
}
.auth-error {
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  background: var(--red-soft);
  color: var(--red);
  font-size: 13px;
  font-weight: 500;
}
.auth-hint {
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  background: var(--orange-soft);
  color: var(--orange);
  font-size: 13px;
  font-weight: 500;
}
.ctl-note {
  margin-left: 6px;
  font-size: 12px;
  font-weight: 400;
  color: var(--faint);
}
.auth-submit {
  width: 100%;
  height: 42px;
  margin-top: 4px;
  font-size: 14px;
}
</style>
