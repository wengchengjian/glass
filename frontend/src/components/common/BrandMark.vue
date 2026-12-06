<script setup lang="ts">
const props = withDefaults(
  defineProps<{
    subtitle?: string
    clickable?: boolean
    title?: string
  }>(),
  {
    subtitle: '',
    clickable: false,
    title: '',
  },
)

const emit = defineEmits<{
  click: []
}>()
</script>

<template>
  <component
    :is="props.clickable ? 'button' : 'div'"
    :type="props.clickable ? 'button' : undefined"
    :title="props.title || undefined"
    class="brand"
    :class="{ 'brand-clickable': props.clickable }"
    @click="props.clickable && emit('click')"
  >
    <span class="brand-icon" aria-hidden="true">
      <svg viewBox="0 0 64 64" fill="none">
        <defs>
          <linearGradient id="glass-prism-bg" x1="6" y1="4" x2="58" y2="60" gradientUnits="userSpaceOnUse">
            <stop offset="0" stop-color="#221816" />
            <stop offset="1" stop-color="#3a251d" />
          </linearGradient>
          <linearGradient id="glass-prism-warm" x1="32" y1="8" x2="52" y2="52" gradientUnits="userSpaceOnUse">
            <stop offset="0" stop-color="#fde68a" />
            <stop offset="0.48" stop-color="#f97316" />
            <stop offset="1" stop-color="#e11d48" />
          </linearGradient>
          <linearGradient id="glass-prism-jade" x1="12" y1="20" x2="34" y2="55" gradientUnits="userSpaceOnUse">
            <stop offset="0" stop-color="#6ee7b7" />
            <stop offset="0.55" stop-color="#10b981" />
            <stop offset="1" stop-color="#047857" />
          </linearGradient>
          <linearGradient id="glass-prism-top" x1="32" y1="8" x2="14" y2="33" gradientUnits="userSpaceOnUse">
            <stop offset="0" stop-color="#ffffff" stop-opacity="0.96" />
            <stop offset="1" stop-color="#fda4af" stop-opacity="0.92" />
          </linearGradient>
        </defs>
        <rect x="2" y="2" width="60" height="60" rx="16" fill="url(#glass-prism-bg)" />
        <rect
          x="2.8"
          y="2.8"
          width="58.4"
          height="58.4"
          rx="15.2"
          stroke="url(#glass-prism-warm)"
          stroke-opacity="0.48"
          stroke-width="1.5"
        />
        <!-- Faceted prismatic crystal -->
        <polygon points="32,9 51,21 32,33 13,21" fill="url(#glass-prism-top)" />
        <polygon points="32,33 51,21 51,43 32,55" fill="url(#glass-prism-warm)" />
        <polygon points="32,33 13,21 13,43 32,55" fill="url(#glass-prism-jade)" />
        <polygon points="32,19.5 41.5,25.5 32,31.5 22.5,25.5" fill="#ffffff" fill-opacity="0.88" />
        <path
          d="M32 9L51 21V43L32 55L13 43V21L32 9Z"
          stroke="#ffffff"
          stroke-opacity="0.42"
          stroke-width="1.3"
          stroke-linejoin="round"
        />
      </svg>
    </span>
    <span class="brand-text">
      <strong class="brand-title">GLASS</strong>
      <span v-if="props.subtitle" class="brand-sub">{{ props.subtitle }}</span>
    </span>
  </component>
</template>

<style scoped>
.brand {
  display: inline-flex;
  align-items: center;
  gap: 9px;
  border: none;
  background: transparent;
  padding: 0;
  text-align: left;
  color: var(--text);
}
.brand-clickable {
  cursor: pointer;
  transition: transform 150ms var(--spring-press), opacity 160ms var(--ease);
}
.brand-clickable:hover .brand-icon {
  transform: scale(1.06) rotate(-2deg);
  box-shadow: 0 6px 16px rgba(232, 76, 61, 0.28);
}
.brand-clickable:active {
  transform: scale(0.96);
}
.brand-icon {
  width: 32px;
  height: 32px;
  border-radius: 10px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: none;
  box-shadow: 0 3px 10px rgba(41, 24, 14, 0.22);
  transition: transform 220ms var(--spring-snappy), box-shadow 220ms var(--ease);
}
.brand-icon svg {
  width: 32px;
  height: 32px;
  display: block;
}
.brand-text {
  display: flex;
  flex-direction: column;
  line-height: 1.1;
}
.brand-title {
  font-size: 15.5px;
  font-weight: 800;
  letter-spacing: -0.025em;
  background: var(--grad-brand);
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
}
.brand-sub {
  font-size: 10.5px;
  font-weight: 500;
  color: var(--muted);
  margin-top: 2px;
}
</style>
