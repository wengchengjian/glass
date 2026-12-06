<script setup lang="ts">
import { onMounted, onUnmounted } from 'vue'

const props = withDefaults(
  defineProps<{
    open: boolean
    maxWidth?: string
    ariaLabel?: string
  }>(),
  {
    maxWidth: '720px',
    ariaLabel: '对话框',
  },
)

const emit = defineEmits<{
  close: []
}>()

function onKeydown(e: KeyboardEvent): void {
  if (props.open && e.key === 'Escape') {
    emit('close')
  }
}

onMounted(() => window.addEventListener('keydown', onKeydown))
onUnmounted(() => window.removeEventListener('keydown', onKeydown))
</script>

<template>
  <Teleport to="body">
    <Transition name="modal-spring">
      <div
        v-if="props.open"
        class="modal-backdrop"
        role="dialog"
        aria-modal="true"
        :aria-label="props.ariaLabel"
        @click.self="emit('close')"
      >
        <div class="modal-panel" :style="{ maxWidth: props.maxWidth }">
          <div class="sheet-grabber" aria-hidden="true" />
          <slot />
        </div>
      </div>
    </Transition>
  </Teleport>
</template>

<style scoped>
.modal-backdrop {
  position: fixed;
  inset: 0;
  z-index: var(--z-modal);
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 20px;
  background: rgba(15, 23, 42, 0.36);
  backdrop-filter: blur(12px);
  -webkit-backdrop-filter: blur(12px);
}
:global(html[data-theme='dark']) .modal-backdrop {
  background: rgba(0, 0, 0, 0.68);
}
.modal-panel {
  position: relative;
  width: 100%;
  max-height: calc(100dvh - 48px);
  overflow-y: auto;
  background: var(--surface-solid);
  border: 1px solid var(--line-strong);
  border-radius: var(--radius-xl);
  padding: 22px 24px 24px;
  box-shadow: var(--shadow-lg);
  will-change: transform, opacity;
}
.sheet-grabber {
  display: none;
  width: 38px;
  height: 4px;
  border-radius: var(--radius-pill);
  background: var(--line-strong);
  margin: -6px auto 14px;
}

@media (max-width: 640px) {
  .modal-backdrop {
    align-items: flex-end;
    padding: 0;
  }
  .modal-panel {
    max-width: 100% !important;
    max-height: 90dvh;
    border-radius: 26px 26px 0 0;
    border-bottom: none;
    padding: 16px 18px max(24px, env(safe-area-inset-bottom));
  }
  .sheet-grabber {
    display: block;
  }
}

.modal-spring-enter-active,
.modal-spring-leave-active {
  transition: opacity 220ms var(--ease);
}
.modal-spring-enter-active .modal-panel {
  transition: transform 360ms var(--spring-fluid), opacity 220ms var(--ease);
}
.modal-spring-leave-active .modal-panel {
  transition: transform 190ms cubic-bezier(0.4, 0, 1, 1), opacity 160ms ease;
}
.modal-spring-enter-from,
.modal-spring-leave-to {
  opacity: 0;
}
.modal-spring-enter-from .modal-panel {
  opacity: 0;
  transform: translateY(22px) scale(0.95);
}
.modal-spring-leave-to .modal-panel {
  opacity: 0;
  transform: translateY(12px) scale(0.975);
}
</style>
