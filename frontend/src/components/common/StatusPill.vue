<script setup lang="ts">
import { computed } from 'vue'
import type { WorkerStatus } from '@/types/api'
import { UPDATE_PHASE_TEXT } from '@/utils/format'

const props = defineProps<{
  status: WorkerStatus | string
  phase?: string
  targetVersion?: string
}>()

const meta = computed(() => {
  if (props.status === 'updating') {
    const p = props.phase ? UPDATE_PHASE_TEXT[props.phase] || props.phase : ''
    const v = props.targetVersion ? ` → ${props.targetVersion}` : ''
    return {
      cls: 'pill blue updating-pill',
      text: '更新中',
      title: `更新中${p ? ` · ${p}` : ''}${v}`,
    }
  }
  if (props.status === 'online') {
    return { cls: 'pill green', text: '在线', title: '节点在线' }
  }
  if (props.status === 'sleeping') {
    return { cls: 'pill orange', text: '休眠', title: '节点休眠（低电或资源受限）' }
  }
  if (props.status === 'draining') {
    return { cls: 'pill blue', text: '排空中', title: '弹性节点正在排空并退出' }
  }
  return { cls: 'pill gray', text: '离线', title: '节点离线' }
})
</script>

<template>
  <span :class="meta.cls" :title="meta.title">{{ meta.text }}</span>
</template>
