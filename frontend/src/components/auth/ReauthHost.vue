<script setup lang="ts">
import { onUnmounted, shallowRef } from 'vue'
import ReauthDialog from '@/components/auth/ReauthDialog.vue'
import {
  cancelReauth,
  completeReauth,
  pendingReauth,
  subscribeReauth,
} from '@/auth/reauth'

const open = shallowRef(false)
const scope = shallowRef('')
const title = shallowRef('再次验证')

function sync(): void {
  const request = pendingReauth()
  if (request) {
    scope.value = request.scope
    title.value = request.title
    open.value = true
  } else {
    open.value = false
  }
}

const unsubscribe = subscribeReauth(sync)
sync()
onUnmounted(unsubscribe)
</script>

<template>
  <ReauthDialog
    :open="open"
    :scope="scope"
    :title="title"
    @close="cancelReauth"
    @granted="completeReauth"
  />
</template>
