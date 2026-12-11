<script setup lang="ts">
import { computed } from 'vue'

const props = withDefaults(
  defineProps<{
    tone?: 'online' | 'offline' | 'accent' | 'warning' | 'danger'
    label: string
    pulse?: boolean
  }>(),
  {
    tone: 'offline',
    pulse: false,
  },
)

const pillStyle = computed(() => {
  switch (props.tone) {
    case 'online':
      return {
        color: 'var(--success-text)',
        background: 'var(--success-bg)',
        borderColor: 'transparent',
      }
    case 'accent':
      return {
        color: 'var(--accent-text)',
        background: 'var(--bg-selected)',
        borderColor: 'transparent',
      }
    case 'warning':
      return {
        color: 'var(--warning)',
        background: 'var(--warning-bg)',
        borderColor: 'transparent',
      }
    case 'danger':
      return {
        color: 'var(--danger)',
        background: 'var(--danger-bg)',
        borderColor: 'transparent',
      }
    default:
      return {
        color: 'var(--text-secondary)',
        background: 'var(--bg-subtle)',
        borderColor: 'var(--border-hairline)',
      }
  }
})
</script>

<template>
  <span
    class="inline-flex items-center gap-1.5 h-[22px] px-2.5 rounded-full text-[12px] font-medium border tabular whitespace-nowrap"
    :style="pillStyle"
  >
    <span
      class="w-1.5 h-1.5 rounded-full shrink-0"
      :class="{ 'kfr-dot-breathe': pulse }"
      :style="{ background: tone === 'offline' ? 'var(--text-tertiary)' : 'currentColor' }"
    />
    <span>{{ label }}</span>
  </span>
</template>
