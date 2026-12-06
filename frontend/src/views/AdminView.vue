<script setup lang="ts">
import { onMounted, reactive, shallowRef } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import PaginationBar from '@/components/accounts/PaginationBar.vue'
import { adminApi } from '@/api'
import { useCopy } from '@/composables/useCopy'
import { useAppStore } from '@/stores/app'
import { useAuthStore } from '@/stores/auth'
import type {
  AdminUserItem,
  AuditEventItem,
  InviteItem,
  UserRole,
} from '@/types/api'
import { ROLE_BADGE_TEXT, fmtUtcCst } from '@/utils/format'

const app = useAppStore()
const auth = useAuthStore()
const { copy } = useCopy()

const invites = shallowRef<InviteItem[]>([])
const inviteStatus = shallowRef('all')
const inviteQuery = shallowRef('')
const invitePage = shallowRef(1)
const invitePageSize = 20
const inviteTotal = shallowRef(0)

const users = shallowRef<AdminUserItem[]>([])
const userQuery = shallowRef('')
const userRole = shallowRef('all')
const userStatus = shallowRef('all')
const userPage = shallowRef(1)
const userPageSize = 20
const userTotal = shallowRef(0)

const loading = shallowRef(false)

const AUDIT_PAGE_SIZE = 30
const auditRows = shallowRef<AuditEventItem[]>([])
const auditAction = shallowRef('all')
const auditRole = shallowRef('all')
const auditQuery = shallowRef('')
const auditDays = shallowRef(0)
const auditPage = shallowRef(1)
const auditTotal = shallowRef(0)
const auditLoading = shallowRef(false)

const AUDIT_ACTIONS: Array<{ value: string; label: string }> = [
  { value: 'all', label: '全部操作' },
  { value: 'invite-create', label: '签发邀请码' },
  { value: 'invite-revoke', label: '作废邀请码' },
  { value: 'invite-delete', label: '删除邀请码' },
  { value: 'user-create', label: '创建账号' },
  { value: 'user-update', label: '修改成员' },
  { value: 'user-password-reset', label: '重置密码' },
  { value: 'user-kick', label: '踢下线' },
  { value: 'login', label: '登录' },
  { value: 'reauth', label: '二次验证' },
  { value: 'totp-setup', label: '绑定 TOTP' },
  { value: 'totp-confirm', label: '确认 TOTP' },
  { value: 'quota-limit', label: '租户限流' },
  { value: 'quota-kick', label: '租户踢下线' },
  { value: 'row-budget', label: '行数超限' },
  { value: 'scan-pattern', label: '扫描风控' },
  { value: 'fingerprint-mismatch', label: '指纹不符' },
  { value: 'fingerprint-rebind', label: '指纹重绑' },
  { value: 'device-approve', label: '设备批准' },
  { value: 'device-revoke', label: '设备撤销' },
  { value: 'device-key-issue', label: '设备密钥' },
  { value: 'download-ticket', label: '下载凭证' },
  { value: 'host-token-issue', label: '签发主机令牌' },
  { value: 'host-token-revoke', label: '撤销主机令牌' },
  { value: 'signature-fail', label: '签名失败' },
]

function auditActionLabel(action: string): string {
  return AUDIT_ACTIONS.find((item) => item.value === action)?.label || action
}

const form = reactive({
  role: 'vip' as UserRole,
  maxUses: 1,
  expiresDays: 7,
  note: '',
})
const creating = shallowRef(false)
const createdInvite = shallowRef<InviteItem | null>(null)
const confirmRevokeCode = shallowRef<string | null>(null)
const confirmDeleteCode = shallowRef<string | null>(null)

// Password reset modal
const resetTarget = shallowRef<AdminUserItem | null>(null)
const resetPwd = shallowRef('')
const resetting = shallowRef(false)

// Manual account creation (tenant onboarding)
const showCreateUser = shallowRef(false)
const creatingUser = shallowRef(false)
const newUser = reactive({
  username: '',
  password: '',
  display_name: '',
  role: 'tenant' as 'admin' | 'tenant',
})

function invitePill(status: InviteItem['status']): { cls: string; text: string } {
  if (status === 'active') return { cls: 'green', text: '可用' }
  if (status === 'exhausted') return { cls: 'gray', text: '已用完' }
  if (status === 'expired') return { cls: 'orange', text: '已过期' }
  return { cls: 'red', text: '已作废' }
}

function inviteLink(code: string): string {
  return `${window.location.origin}/?invite=${encodeURIComponent(code)}`
}

async function loadInvites(): Promise<void> {
  const res = await adminApi.invites({
    status: inviteStatus.value,
    q: inviteQuery.value,
    page: invitePage.value,
    page_size: invitePageSize,
  })
  invites.value = res.items || []
  inviteTotal.value = res.total || 0
  if (!invites.value.length && inviteTotal.value > 0 && invitePage.value > 1) {
    invitePage.value = Math.max(1, Math.ceil(inviteTotal.value / invitePageSize))
    await loadInvites()
  }
}

async function loadUsers(): Promise<void> {
  const res = await adminApi.users({
    q: userQuery.value,
    role: userRole.value,
    status: userStatus.value,
    page: userPage.value,
    page_size: userPageSize,
  })
  users.value = res.items || []
  userTotal.value = res.total || 0
  if (!users.value.length && userTotal.value > 0 && userPage.value > 1) {
    userPage.value = Math.max(1, Math.ceil(userTotal.value / userPageSize))
    await loadUsers()
  }
}

async function loadAudit(): Promise<void> {
  auditLoading.value = true
  try {
    const res = await adminApi.audit({
      page: auditPage.value,
      page_size: AUDIT_PAGE_SIZE,
      action: auditAction.value,
      role: auditRole.value,
      q: auditQuery.value,
      days: auditDays.value || undefined,
    })
    auditRows.value = res.items || []
    auditTotal.value = res.total || 0
    if (!auditRows.value.length && auditTotal.value > 0 && auditPage.value > 1) {
      auditPage.value = Math.max(1, Math.ceil(auditTotal.value / AUDIT_PAGE_SIZE))
      await loadAudit()
    }
  } finally {
    auditLoading.value = false
  }
}

async function loadAll(): Promise<void> {
  loading.value = true
  try {
    await Promise.all([loadInvites(), loadUsers(), loadAudit()])
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '加载失败', 'err')
  } finally {
    loading.value = false
  }
}

function onInviteFilter(): void {
  invitePage.value = 1
  loadInvites().catch((e) => app.notify(e instanceof Error ? e.message : '加载失败', 'err'))
}

function onInvitePage(page: number): void {
  invitePage.value = page
  loadInvites().catch((e) => app.notify(e instanceof Error ? e.message : '加载失败', 'err'))
}

function onUserFilter(): void {
  userPage.value = 1
  loadUsers().catch((e) => app.notify(e instanceof Error ? e.message : '加载失败', 'err'))
}

function onUserPage(page: number): void {
  userPage.value = page
  loadUsers().catch((e) => app.notify(e instanceof Error ? e.message : '加载失败', 'err'))
}

function onAuditFilter(): void {
  auditPage.value = 1
  loadAudit().catch((e) => app.notify(e instanceof Error ? e.message : '加载失败', 'err'))
}

function onAuditPage(page: number): void {
  auditPage.value = page
  loadAudit().catch((e) => app.notify(e instanceof Error ? e.message : '加载失败', 'err'))
}

async function onCreateInvite(): Promise<void> {
  creating.value = true
  try {
    const res = await adminApi.createInvite({
      role: form.role,
      max_uses: Number(form.maxUses || 1),
      expires_days: Number(form.expiresDays || 0),
      note: form.note.trim(),
    })
    createdInvite.value = res
    form.note = ''
    app.notify(`已签发邀请码 ${res.code}`, 'ok')
    await loadAll()
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '签发失败', 'err')
  } finally {
    creating.value = false
  }
}

async function onRevoke(code: string): Promise<void> {
  if (confirmRevokeCode.value !== code) {
    confirmRevokeCode.value = code
    window.setTimeout(() => {
      if (confirmRevokeCode.value === code) confirmRevokeCode.value = null
    }, 4000)
    return
  }
  confirmRevokeCode.value = null
  try {
    await adminApi.revokeInvite(code)
    app.notify(`邀请码 ${code} 已作废`, 'ok')
    await loadAll()
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '操作失败', 'err')
  }
}

async function onDeleteInvite(code: string): Promise<void> {
  if (confirmDeleteCode.value !== code) {
    confirmDeleteCode.value = code
    window.setTimeout(() => {
      if (confirmDeleteCode.value === code) confirmDeleteCode.value = null
    }, 4000)
    return
  }
  confirmDeleteCode.value = null
  try {
    await adminApi.deleteInvite(code)
    app.notify(`邀请码 ${code} 已删除`, 'ok')
    await loadAll()
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '删除失败', 'err')
  }
}

async function onRoleChange(u: AdminUserItem, role: UserRole): Promise<void> {
  try {
    await adminApi.updateUser(u.id, { role })
    app.notify(`已更新 ${u.username} 角色为 ${ROLE_BADGE_TEXT[role]}`, 'ok')
    await loadAll()
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '修改角色失败', 'err')
    await loadAll()
  }
}

async function onToggleActive(u: AdminUserItem): Promise<void> {
  try {
    await adminApi.updateUser(u.id, { is_active: !u.is_active })
    app.notify(`${u.username} 已${u.is_active ? '禁用' : '启用'}`, 'ok')
    await loadAll()
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '操作失败', 'err')
  }
}

function openResetModal(u: AdminUserItem): void {
  resetTarget.value = u
  resetPwd.value = ''
}

async function onResetSubmit(): Promise<void> {
  if (!resetTarget.value || resetPwd.value.length < 6) return
  resetting.value = true
  try {
    await adminApi.resetPassword(resetTarget.value.id, resetPwd.value)
    app.notify(`已重置 ${resetTarget.value.username} 密码并清除其登录会话`, 'ok')
    resetTarget.value = null
    await loadAll()
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '重置失败', 'err')
  } finally {
    resetting.value = false
  }
}

async function onKick(u: AdminUserItem): Promise<void> {
  try {
    await adminApi.kickUser(u.id)
    app.notify(`已清除 ${u.username} 的全部在线会话`, 'ok')
    await loadAll()
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '操作失败', 'err')
  }
}

function openCreateUser(): void {
  newUser.username = ''
  newUser.password = ''
  newUser.display_name = ''
  newUser.role = 'tenant'
  showCreateUser.value = true
}

async function onCreateUser(): Promise<void> {
  if (newUser.username.trim().length < 2 || newUser.password.length < 6) return
  creatingUser.value = true
  try {
    const res = await adminApi.createUser({
      username: newUser.username.trim(),
      password: newUser.password,
      display_name: newUser.display_name.trim(),
      role: newUser.role,
    })
    app.notify(`已创建账号 ${res.username}（${res.role}）`, 'ok')
    showCreateUser.value = false
    await loadAll()
  } catch (e) {
    app.notify(e instanceof Error ? e.message : '创建失败', 'err')
  } finally {
    creatingUser.value = false
  }
}

onMounted(() => {
  void loadAll()
})
</script>

<template>
  <section class="page">
    <div class="hero hero-split">
      <div>
        <h1>成员与邀请</h1>
        <p>签发邀请码、调整成员角色与会话审计</p>
      </div>
      <div class="hero-actions">
        <button type="button" class="chip" :disabled="loading" @click="loadAll">
          {{ loading ? '刷新中…' : '刷新' }}
        </button>
      </div>
    </div>

    <div class="card section-gap">
      <div class="section-title">生成新邀请码</div>
      <div class="invite-gen-grid">
        <label class="ctl">
          <span>赋予角色</span>
          <select v-model="form.role">
            <option value="tenant">只读租户（捡漏榜+账号）</option>
            <option value="member">普通成员 (TOP5预览+账号)</option>
            <option value="vip">VIP 会员 (完整TOP20+拆解+趋势)</option>
            <option value="admin">管理员 (全权限+运维管理)</option>
          </select>
        </label>
        <label class="ctl">
          <span>可用次数</span>
          <input v-model.number="form.maxUses" type="number" min="1" max="1000" class="mono" />
        </label>
        <label class="ctl">
          <span>有效天数（0=永久）</span>
          <input v-model.number="form.expiresDays" type="number" min="0" max="3650" class="mono" />
        </label>
        <label class="ctl note-ctl">
          <span>备注对象</span>
          <input v-model="form.note" placeholder="如：发给群友张三（VIP试用）" maxlength="120" />
        </label>
        <button type="button" class="btn-gold gen-btn" :disabled="creating" @click="onCreateInvite">
          {{ creating ? '签发中…' : '立即签发邀请码' }}
        </button>
      </div>

      <div v-if="createdInvite" class="created-box">
        <div>
          <span class="faint created-label">已生成邀请码</span>
          <strong class="mono text-gold created-code">
            {{ createdInvite.code }}（{{ createdInvite.role_label || createdInvite.role }}）
          </strong>
        </div>
        <div class="btn-row">
          <button
            type="button"
            class="chip"
            @click="copy(createdInvite.code, '邀请码已复制')"
          >
            复制邀请码
          </button>
          <button
            type="button"
            class="btn-gold"
            @click="copy(inviteLink(createdInvite.code), '注册直达链接已复制')"
          >
            复制注册直达链接
          </button>
        </div>
      </div>
    </div>

    <div class="card section-gap">
      <div class="section-title">
        <span>已签发邀请码</span>
        <span class="count">共 {{ inviteTotal }} 条</span>
        <div class="filter-row">
          <select v-model="inviteStatus" @change="onInviteFilter">
            <option value="all">全部状态</option>
            <option value="active">可用</option>
            <option value="expired">已过期</option>
            <option value="exhausted">已用完</option>
            <option value="revoked">已作废</option>
          </select>
          <input
            v-model="inviteQuery"
            placeholder="搜索邀请码 / 备注"
            maxlength="64"
            @change="onInviteFilter"
          />
        </div>
      </div>
      <div v-if="!invites.length" class="empty-state">没有匹配的邀请码</div>
      <div v-else class="table-wrap" tabindex="0" role="region" aria-label="邀请码列表">
        <table class="table">
          <thead>
            <tr>
              <th>邀请码</th>
              <th>角色</th>
              <th>已用 / 上限</th>
              <th>过期时间(UTC)</th>
              <th>备注</th>
              <th>注册成员</th>
              <th>签发人</th>
              <th>状态</th>
              <th class="text-right">操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="inv in invites" :key="inv.code">
              <td class="mono">{{ inv.code }}</td>
              <td>
                <span class="role-badge" :class="inv.role">
                  {{ ROLE_BADGE_TEXT[inv.role] || inv.role }}
                </span>
              </td>
              <td class="mono">{{ inv.used_count }} / {{ inv.max_uses }}</td>
              <td class="faint mono">
                {{ inv.expires_at ? fmtUtcCst(inv.expires_at, { year: true, seconds: false }) : '永久有效' }}
              </td>
              <td class="faint">{{ inv.note || '—' }}</td>
              <td class="faint">{{ (inv.redeemed_by || []).join(', ') || '—' }}</td>
              <td class="faint">{{ inv.creator_name || '—' }}</td>
              <td>
                <span class="pill" :class="invitePill(inv.status).cls">
                  {{ invitePill(inv.status).text }}
                </span>
              </td>
              <td class="text-right">
                <div class="btn-row actions-end">
                  <button
                    type="button"
                    class="chip mini-btn"
                    @click="copy(inviteLink(inv.code), '注册链接已复制')"
                  >
                    复制链接
                  </button>
                  <button
                    v-if="inv.status === 'active'"
                    type="button"
                    class="chip mini-btn danger"
                    @click="onRevoke(inv.code)"
                  >
                    {{ confirmRevokeCode === inv.code ? '确认作废?' : '作废' }}
                  </button>
                  <button
                    v-else
                    type="button"
                    class="chip mini-btn danger"
                    @click="onDeleteInvite(inv.code)"
                  >
                    {{ confirmDeleteCode === inv.code ? '确认删除?' : '删除' }}
                  </button>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <PaginationBar
        :page="invitePage"
        :total="inviteTotal"
        :size="invitePageSize"
        @change="onInvitePage"
      />
    </div>

    <div class="card section-gap">
      <div class="section-title">
        <span>成员账号名册</span>
        <span class="count">共 {{ userTotal }} 人</span>
        <div class="filter-row">
          <select v-model="userRole" @change="onUserFilter">
            <option value="all">全部角色</option>
            <option value="admin">管理员</option>
            <option value="vip">VIP 会员</option>
            <option value="member">普通成员</option>
            <option value="tenant">只读租户</option>
          </select>
          <select v-model="userStatus" @change="onUserFilter">
            <option value="all">全部状态</option>
            <option value="active">正常</option>
            <option value="disabled">已禁用</option>
          </select>
          <input
            v-model="userQuery"
            placeholder="搜索用户名 / 昵称"
            maxlength="32"
            @change="onUserFilter"
          />
        </div>
        <button type="button" class="chip mini-btn title-btn" @click="openCreateUser">
          新建账号
        </button>
      </div>
      <div class="table-wrap" tabindex="0" role="region" aria-label="成员账号">
        <table class="table">
          <thead>
            <tr>
              <th>用户名 / 昵称</th>
              <th>角色权限</th>
              <th>状态</th>
              <th>邀请来源</th>
              <th>在线会话</th>
              <th>最近登录(UTC)</th>
              <th class="text-right">操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="u in users" :key="u.id">
              <td>
                {{
                  u.display_name && u.display_name !== u.username
                    ? `${u.username}（${u.display_name}）`
                    : u.username
                }}
                <span v-if="auth.user && u.id === auth.user.id" class="pill gold self-tag">当前</span>
              </td>
              <td>
                <select
                  class="role-select"
                  :value="u.role"
                  @change="onRoleChange(u, ($event.target as HTMLSelectElement).value as UserRole)"
                >
                  <option value="tenant">只读租户</option>
                  <option value="member">普通成员</option>
                  <option value="vip">VIP 会员</option>
                  <option value="admin">管理员</option>
                </select>
              </td>
              <td>
                <span class="pill" :class="u.is_active ? 'green' : 'red'">
                  {{ u.is_active ? '正常' : '已禁用' }}
                </span>
              </td>
              <td class="faint mono">
                {{ u.inviter_name ? `${u.inviter_name} · ${u.invite_code || ''}` : '首次初始化' }}
              </td>
              <td class="mono">{{ u.active_sessions || 0 }}</td>
              <td class="faint mono">{{ u.last_login_at ? fmtUtcCst(u.last_login_at, { year: true, seconds: false }) : '—' }}</td>
              <td class="text-right">
                <div class="btn-row actions-end">
                  <button type="button" class="chip mini-btn" @click="onToggleActive(u)">
                    {{ u.is_active ? '禁用' : '启用' }}
                  </button>
                  <button type="button" class="chip mini-btn" @click="openResetModal(u)">
                    重置密码
                  </button>
                  <button type="button" class="chip mini-btn danger" @click="onKick(u)">
                    踢下线
                  </button>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <PaginationBar
        :page="userPage"
        :total="userTotal"
        :size="userPageSize"
        @change="onUserPage"
      />
    </div>

    <div class="card section-gap">
      <div class="section-title">
        <span>操作审计</span>
        <span class="count">共 {{ auditTotal }} 条 · 管理员与租户同表</span>
        <div class="filter-row">
          <select v-model="auditAction" @change="onAuditFilter">
            <option v-for="item in AUDIT_ACTIONS" :key="item.value" :value="item.value">
              {{ item.label }}
            </option>
          </select>
          <select v-model="auditRole" @change="onAuditFilter">
            <option value="all">全部角色</option>
            <option value="admin">管理员</option>
            <option value="vip">VIP 会员</option>
            <option value="member">普通成员</option>
            <option value="tenant">只读租户</option>
          </select>
          <select v-model.number="auditDays" @change="onAuditFilter">
            <option :value="0">全部时间</option>
            <option :value="1">近 24 小时</option>
            <option :value="7">近 7 天</option>
            <option :value="30">近 30 天</option>
            <option :value="90">近 90 天</option>
          </select>
          <input
            v-model="auditQuery"
            placeholder="搜索操作人 / 对象"
            maxlength="32"
            @change="onAuditFilter"
          />
        </div>
      </div>
      <div v-if="!auditRows.length" class="empty-state">
        {{ auditLoading ? '加载中…' : '窗口内没有审计记录' }}
      </div>
      <div v-else class="table-wrap" tabindex="0" role="region" aria-label="操作审计">
        <table class="table">
          <thead>
            <tr>
              <th>时间(UTC)</th>
              <th>操作人</th>
              <th>角色</th>
              <th>操作</th>
              <th>对象</th>
              <th>IP</th>
              <th>结果</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="row in auditRows" :key="row.id">
              <td class="faint mono">{{ fmtUtcCst(row.ts, { year: true, seconds: false }) }}</td>
              <td class="mono">{{ row.actor || '—' }}</td>
              <td class="faint">{{ row.role || '—' }}</td>
              <td class="mono" :title="row.action">{{ auditActionLabel(row.action) }}</td>
              <td class="faint mono">{{ row.target || '—' }}</td>
              <td class="faint mono">{{ row.ip || '—' }}</td>
              <td>
                <span class="pill" :class="row.result === 'ok' ? 'green' : 'red'">
                  {{ row.result }}
                </span>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <PaginationBar
        :page="auditPage"
        :total="auditTotal"
        :size="AUDIT_PAGE_SIZE"
        @change="onAuditPage"
      />
    </div>

    <BaseModal
      :open="showCreateUser"
      max-width="420px"
      aria-label="新建账号"
      @close="showCreateUser = false"
    >
      <div class="section-title">
        <span>新建账号</span>
        <button type="button" class="chip close-btn" @click="showCreateUser = false">关闭</button>
      </div>
      <form class="reset-form" @submit.prevent="onCreateUser">
        <label class="ctl">
          <span>用户名（2-32 位字母、数字或 . _ -）</span>
          <input v-model="newUser.username" required minlength="2" maxlength="32" autocomplete="off" />
        </label>
        <label class="ctl">
          <span>初始密码（至少 6 位，首次登录后会要求绑定 TOTP）</span>
          <input
            v-model="newUser.password"
            type="password"
            required
            minlength="6"
            autocomplete="new-password"
          />
        </label>
        <label class="ctl">
          <span>显示名称（可选）</span>
          <input v-model="newUser.display_name" maxlength="32" />
        </label>
        <label class="ctl">
          <span>角色</span>
          <select v-model="newUser.role">
            <option value="tenant">只读租户</option>
            <option value="admin">管理员</option>
          </select>
        </label>
        <button type="submit" class="btn-gold" :disabled="creatingUser">
          {{ creatingUser ? '创建中…' : '创建账号' }}
        </button>
      </form>
    </BaseModal>

    <BaseModal
      :open="Boolean(resetTarget)"
      max-width="420px"
      aria-label="重置成员密码"
      @close="resetTarget = null"
    >
      <div class="section-title">
        <span>重置密码 · {{ resetTarget?.username }}</span>
        <button type="button" class="chip close-btn" @click="resetTarget = null">关闭</button>
      </div>
      <form class="reset-form" @submit.prevent="onResetSubmit">
        <label class="ctl">
          <span>设置新密码（至少 6 位，重置后会清除其现有会话）</span>
          <input
            v-model="resetPwd"
            type="password"
            required
            minlength="6"
            autocomplete="new-password"
            placeholder="请输入新密码"
          />
        </label>
        <button type="submit" class="btn-gold" :disabled="resetting">
          {{ resetting ? '重置中…' : '确认重置密码' }}
        </button>
      </form>
    </BaseModal>
  </section>
</template>

<style scoped>
.section-gap {
  margin-bottom: 16px;
}
.invite-gen-grid {
  display: grid;
  grid-template-columns: 220px 100px 120px minmax(180px, 1fr) auto;
  align-items: end;
  gap: 10px;
}
@media (max-width: 960px) {
  .invite-gen-grid {
    grid-template-columns: 1fr 1fr;
  }
  .note-ctl,
  .gen-btn {
    grid-column: span 2;
  }
}
.created-box {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  margin-top: 14px;
  padding: 12px 14px;
  border-radius: var(--radius-sm);
  background: var(--gold-soft);
  border: 1px solid var(--gold-border);
}
.created-label {
  font-size: 12px;
}
.created-code {
  font-size: 16px;
  margin-left: 10px;
}
.actions-end {
  justify-content: flex-end;
}
.mini-btn {
  height: 26px;
  padding: 0 9px;
  font-size: 12px;
}
.role-select {
  height: 28px;
  padding: 0 8px;
  border-radius: 7px;
  border: 1px solid var(--line);
  background: var(--surface-2);
  font-size: 12px;
}
.self-tag {
  margin-left: 6px;
}
.title-btn {
  margin-left: auto;
}
.filter-row {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-left: auto;
}
.filter-row select,
.filter-row input {
  height: 28px;
  padding: 0 8px;
  border-radius: 7px;
  border: 1px solid var(--line);
  background: var(--surface-2);
  font-size: 12px;
}
.filter-row input {
  width: 160px;
}
@media (max-width: 720px) {
  .filter-row {
    width: 100%;
    margin-left: 0;
    flex-wrap: wrap;
  }
  .filter-row input {
    flex: 1;
    min-width: 120px;
  }
}
.close-btn {
  margin-left: auto;
}
.reset-form {
  display: flex;
  flex-direction: column;
  gap: 14px;
  margin-top: 12px;
}
</style>
