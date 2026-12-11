<script setup lang="ts">
import { computed } from 'vue'
import { Laptop, Monitor, Smartphone, Terminal } from 'lucide-vue-next'

const props = defineProps<{
  os?: string
}>()

const normalized = computed(() => (props.os || '').toLowerCase())

const osMeta = computed(() => {
  const val = normalized.value
  if (val.includes('mac') || val.includes('darwin') || val.includes('osx')) {
    return { label: 'macOS', kind: 'mac' as const }
  }
  if (val.includes('win')) {
    return { label: 'Windows', kind: 'win' as const }
  }
  if (val.includes('linux') || val.includes('ubuntu') || val.includes('debian')) {
    return { label: 'Linux', kind: 'linux' as const }
  }
  if (val.includes('android') || val.includes('ios') || val.includes('harmony')) {
    return { label: props.os || '移动设备', kind: 'mobile' as const }
  }
  return { label: props.os || '未知系统', kind: 'other' as const }
})
</script>

<template>
  <span
    class="inline-flex items-center justify-center w-8 h-8 rounded-[8px] shrink-0"
    :title="osMeta.label"
    style="background: var(--bg-subtle); color: var(--text-secondary)"
  >
    <Laptop v-if="osMeta.kind === 'mac'" :size="16" />
    <Monitor v-else-if="osMeta.kind === 'win'" :size="16" />
    <Terminal v-else-if="osMeta.kind === 'linux'" :size="16" />
    <Smartphone v-else-if="osMeta.kind === 'mobile'" :size="16" />
    <Monitor v-else :size="16" />
  </span>
</template>
