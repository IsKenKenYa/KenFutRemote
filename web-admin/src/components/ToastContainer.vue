<script setup lang="ts">
import { AlertCircle, CheckCircle2, Info, X } from 'lucide-vue-next'
import { useToast } from '@/composables/useToast'

const { toasts, dismiss } = useToast()
</script>

<template>
  <div class="fixed top-4 right-4 z-50 flex flex-col gap-2 pointer-events-none max-w-[380px]">
    <TransitionGroup
      enter-active-class="transition duration-200 ease-out"
      enter-from-class="opacity-0 translate-y-1 scale-95"
      enter-to-class="opacity-100 translate-y-0 scale-100"
      leave-active-class="transition duration-150 ease-in"
      leave-from-class="opacity-100 translate-y-0 scale-100"
      leave-to-class="opacity-0 translate-y-1 scale-95"
    >
      <div
        v-for="item in toasts"
        :key="item.id"
        class="pointer-events-auto flex items-center gap-2.5 px-3.5 py-2.5 rounded-[12px] border text-[13px]"
        style="background: var(--bg-elevated); border-color: var(--border-hairline); box-shadow: var(--shadow-2); color: var(--text-primary)"
      >
        <CheckCircle2 v-if="item.kind === 'success'" :size="16" class="shrink-0" style="color: var(--success)" />
        <AlertCircle v-else-if="item.kind === 'error'" :size="16" class="shrink-0" style="color: var(--danger)" />
        <Info v-else :size="16" class="shrink-0" style="color: var(--accent)" />
        <span class="flex-1 leading-snug">{{ item.message }}</span>
        <button
          type="button"
          class="kfr-icon-btn !w-6 !h-6 shrink-0"
          aria-label="关闭通知"
          @click="dismiss(item.id)"
        >
          <X :size="14" />
        </button>
      </div>
    </TransitionGroup>
  </div>
</template>
