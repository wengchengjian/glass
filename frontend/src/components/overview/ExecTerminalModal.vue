<script setup lang="ts">
import { shallowRef, watch } from 'vue'
import BaseModal from '@/components/common/BaseModal.vue'
import { clusterApi } from '@/api'
import { requestReauth } from '@/auth/reauth'
import { useAppStore } from '@/stores/app'

const app = useAppStore()
const command = shallowRef('')
const output = shallowRef('')
const statusText = shallowRef('')
const running = shallowRef(false)

watch(
  () => app.execWorkerId,
  (wid) => {
    if (wid) {
      output.value = ''
      statusText.value = ''
    }
  },
)

async function runCommand(): Promise<void> {
  const wid = app.execWorkerId
  const cmd = command.value.trim()
  if (!wid || !cmd) return
  running.value = true
  statusText.value = '执行中…'
  output.value = ''
  try {
    const grant = await requestReauth('exec', '远程命令验证')
    const res = await clusterApi.execNode(wid, cmd, 30, grant)
    statusText.value = `exit ${res.exit_code}`
    const chunks = [res.stdout, res.stderr].filter(Boolean)
    output.value = chunks.join('\n--- stderr ---\n') || '（无输出）'
  } catch (e) {
    statusText.value = '失败'
    output.value = e instanceof Error ? e.message : String(e)
  } finally {
    running.value = false
  }
}
</script>

<template>
  <BaseModal
    :open="Boolean(app.execWorkerId)"
    max-width="760px"
    aria-label="远程终端"
    @close="app.closeExec()"
  >
    <div class="section-title">
      <span>远程终端 · <span class="mono text-gold">{{ app.execWorkerId }}</span></span>
      <button type="button" class="chip close-btn" @click="app.closeExec()">关闭</button>
    </div>

    <textarea
      v-model="command"
      class="exec-input mono"
      rows="3"
      placeholder="输入命令（Ctrl+Enter 执行），例如：tail -n 50 ~/phone-glass.log"
      @keydown.ctrl.enter.prevent="runCommand"
    />

    <div class="exec-actions">
      <button type="button" class="btn-gold" :disabled="running" @click="runCommand">
        {{ running ? '执行中…' : '执行命令' }}
      </button>
      <span class="faint mono">{{ statusText }}</span>
    </div>

    <pre class="exec-output mono">{{ output }}</pre>
  </BaseModal>
</template>

<style scoped>
.close-btn {
  margin-left: auto;
}
.exec-input {
  width: 100%;
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--line);
  background: var(--surface-2);
  font-size: 13px;
  resize: vertical;
}
.exec-actions {
  display: flex;
  align-items: center;
  gap: 12px;
  margin: 10px 0 12px;
}
.exec-output {
  margin: 0;
  min-height: 160px;
  max-height: 360px;
  overflow: auto;
  padding: 12px;
  border-radius: var(--radius-sm);
  background: #06080d;
  border: 1px solid var(--line);
  color: #dbe6f5;
  font-size: 12px;
  line-height: 1.5;
  white-space: pre-wrap;
  word-break: break-all;
}
</style>
