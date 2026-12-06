<script setup lang="ts">
import { onMounted, onUnmounted } from 'vue'

const emit = defineEmits<{
  done: []
}>()

let timer: number | null = null

onMounted(() => {
  timer = window.setTimeout(() => emit('done'), 2200)
})

onUnmounted(() => {
  if (timer !== null) window.clearTimeout(timer)
})
</script>

<template>
  <div class="boot-splash" role="status" aria-label="正在启动">
    <div class="splash-stage">
      <div class="ring ring-1" />
      <div class="ring ring-2" />
      <div class="ring ring-3" />
      <div class="core">
        <span class="brand">GLASS</span>
        <span class="tagline">CONTROL PLANE</span>
      </div>
    </div>
    <div class="progress"><span /></div>
  </div>
</template>

<style scoped>
.boot-splash {
  position: fixed;
  inset: 0;
  z-index: 9999;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 28px;
  background: radial-gradient(circle at 50% 45%, #1d1a17 0%, #09090b 70%);
  color: #f5efe7;
  animation: splash-out 260ms ease 1.94s forwards;
}
.splash-stage {
  position: relative;
  width: 260px;
  height: 260px;
  display: grid;
  place-items: center;
}
.ring {
  position: absolute;
  border-radius: 50%;
  border: 1px solid rgba(255, 140, 100, 0.45);
  animation: ring-in 900ms cubic-bezier(0.2, 0.8, 0.2, 1) both;
}
.ring-1 {
  width: 110px;
  height: 110px;
  animation-delay: 60ms;
}
.ring-2 {
  width: 180px;
  height: 180px;
  border-color: rgba(120, 200, 180, 0.35);
  animation-delay: 160ms;
}
.ring-3 {
  width: 250px;
  height: 250px;
  border-color: rgba(245, 239, 231, 0.16);
  animation-delay: 260ms;
}
.core {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  animation: core-in 700ms ease 300ms both;
}
.brand {
  font-size: 34px;
  font-weight: 700;
  letter-spacing: 0.24em;
}
.tagline {
  font-size: 10px;
  letter-spacing: 0.38em;
  color: rgba(245, 239, 231, 0.55);
}
.progress {
  width: 180px;
  height: 2px;
  overflow: hidden;
  background: rgba(255, 255, 255, 0.12);
  border-radius: 999px;
}
.progress span {
  display: block;
  height: 100%;
  width: 0;
  background: linear-gradient(90deg, #ff6b4a, #78c8b4);
  animation: progress 1.8s ease 0.15s forwards;
}
@keyframes ring-in {
  from {
    opacity: 0;
    transform: scale(0.6);
  }
  to {
    opacity: 1;
    transform: scale(1);
  }
}
@keyframes core-in {
  from {
    opacity: 0;
    transform: translateY(8px);
  }
  to {
    opacity: 1;
    transform: none;
  }
}
@keyframes progress {
  to {
    width: 100%;
  }
}
@keyframes splash-out {
  to {
    opacity: 0;
    visibility: hidden;
  }
}
</style>
