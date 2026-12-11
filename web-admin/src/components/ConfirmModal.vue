<script setup lang="ts">
import { AlertTriangle, X } from 'lucide-vue-next'

withDefaults(
  defineProps<{
    open: boolean
    title: string
    message: string
    confirmText?: string
    danger?: boolean
    loading?: boolean
  }>(),
  {
    confirmText: '确认',
    danger: false,
    loading: false,
  },
)

const emit = defineEmits<{
  confirm: []
  cancel: []
}>()
</script>

<template>
  <Teleport to="body">
    <Transition
      enter-active-class="transition duration-150 ease-out"
      enter-from-class="opacity-0"
      enter-to-class="opacity-100"
      leave-active-class="transition duration-120 ease-in"
      leave-from-class="opacity-100"
      leave-to-class="opacity-0"
    >
      <div
        v-if="open"
        class="fixed inset-0 z-50 flex items-center justify-center p-4"
        style="background: rgba(10, 12, 18, 0.45); backdrop-filter: blur(4px)"
        @click.self="!loading && emit('cancel')"
      >
        <div
          class="w-full max-w-[420px] rounded-[16px] border p-5"
          style="background: var(--bg-elevated); border-color: var(--border-hairline); box-shadow: var(--shadow-2)"
        >
          <div class="flex items-start gap-3">
            <div
              v-if="danger"
              class="w-9 h-9 rounded-[10px] grid place-items-center shrink-0"
              style="background: var(--danger-bg); color: var(--danger)"
            >
              <AlertTriangle :size="18" />
            </div>
            <div class="flex-1 min-w-0">
              <div class="flex items-center justify-between gap-2">
                <h3 class="m-0 text-[15px] font-semibold" style="color: var(--text-primary)">
                  {{ title }}
                </h3>
                <button
                  type="button"
                  class="kfr-icon-btn !w-7 !h-7"
                  :disabled="loading"
                  aria-label="关闭"
                  @click="emit('cancel')"
                >
                  <X :size="15" />
                </button>
              </div>
              <p class="mt-2 mb-0 text-[13px] leading-relaxed" style="color: var(--text-secondary)">
                {{ message }}
              </p>
            </div>
          </div>

          <div class="mt-5 flex items-center justify-end gap-2">
            <button type="button" class="kfr-btn kfr-btn-secondary" :disabled="loading" @click="emit('cancel')">
              取消
            </button>
            <button
              type="button"
              class="kfr-btn"
              :class="danger ? 'kfr-btn-danger' : 'kfr-btn-primary'"
              :disabled="loading"
              @click="emit('confirm')"
            >
              {{ loading ? '处理中…' : confirmText }}
            </button>
          </div>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>
