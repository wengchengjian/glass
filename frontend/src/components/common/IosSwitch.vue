<script setup lang="ts">
const props = withDefaults(
  defineProps<{
    modelValue: boolean
    mixed?: boolean
    disabled?: boolean
    size?: 'sm' | 'md'
    ariaLabel?: string
  }>(),
  {
    mixed: false,
    disabled: false,
    size: 'md',
    ariaLabel: '开关',
  },
)

const emit = defineEmits<{
  'update:modelValue': [value: boolean]
}>()

function toggle(): void {
  if (props.disabled) return
  emit('update:modelValue', !props.modelValue)
}
</script>

<template>
  <button
    type="button"
    role="switch"
    class="ios-switch"
    :class="[`ios-switch--${props.size}`, { on: props.modelValue, mixed: props.mixed }]"
    :aria-checked="props.mixed ? 'mixed' : props.modelValue"
    :aria-label="props.ariaLabel"
    :disabled="props.disabled"
    @click.stop="toggle"
  >
    <span class="ios-switch-knob" />
  </button>
</template>

<style scoped>
.ios-switch {
  position: relative;
  display: inline-flex;
  align-items: center;
  width: 44px;
  height: 26px;
  padding: 2px;
  border: none;
  border-radius: var(--radius-pill);
  background: var(--surface-3);
  cursor: pointer;
  flex: none;
  transition: background-color 240ms var(--ease);
}
.ios-switch--sm {
  width: 36px;
  height: 22px;
}
.ios-switch.on {
  background: var(--green-fill);
}
.ios-switch.mixed {
  background: var(--orange-fill);
}
.ios-switch:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.ios-switch-knob {
  width: 22px;
  height: 22px;
  border-radius: var(--radius-pill);
  background: #ffffff;
  box-shadow: 0 2px 5px rgba(0, 0, 0, 0.2), 0 0.5px 1px rgba(0, 0, 0, 0.12);
  transition: transform 280ms var(--spring-snappy), width 180ms var(--ease);
}
.ios-switch--sm .ios-switch-knob {
  width: 18px;
  height: 18px;
}
.ios-switch:active:not(:disabled) .ios-switch-knob {
  width: 26px;
}
.ios-switch--sm:active:not(:disabled) .ios-switch-knob {
  width: 21px;
}
.ios-switch.on .ios-switch-knob {
  transform: translateX(18px);
}
.ios-switch--sm.on .ios-switch-knob {
  transform: translateX(14px);
}
.ios-switch.on:active:not(:disabled) .ios-switch-knob {
  transform: translateX(14px);
}
.ios-switch--sm.on:active:not(:disabled) .ios-switch-knob {
  transform: translateX(11px);
}
.ios-switch.mixed .ios-switch-knob {
  transform: translateX(9px);
}
.ios-switch--sm.mixed .ios-switch-knob {
  transform: translateX(7px);
}
</style>
