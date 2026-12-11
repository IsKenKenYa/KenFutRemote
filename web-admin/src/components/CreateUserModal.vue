<script setup lang="ts">
import { ref, watch } from 'vue'
import { X } from 'lucide-vue-next'
import { ApiError, api } from '@/api/client'
import { useToast } from '@/composables/useToast'

const props = defineProps<{
  open: boolean
}>()

const emit = defineEmits<{
  close: []
  created: []
}>()

const toast = useToast()
const username = ref('')
const password = ref('')
const isAdmin = ref(false)
const submitting = ref(false)

watch(
  () => props.open,
  (isOpen) => {
    if (isOpen) {
      username.value = ''
      password.value = ''
      isAdmin.value = false
    }
  },
)

async function handleSubmit(): Promise<void> {
  if (!username.value.trim() || !password.value) {
    toast.error('请填写用户名和初始密码')
    return
  }
  submitting.value = true
  try {
    await api.createUser({
      username: username.value.trim(),
      password: password.value,
      is_admin: isAdmin.value,
      role: isAdmin.value ? 'admin' : 'user',
    })
    toast.success(`已创建用户 ${username.value.trim()}`)
    emit('created')
    emit('close')
  } catch (err) {
    toast.error(err instanceof ApiError ? err.message : '创建用户失败')
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <Teleport to="body">
    <div
      v-if="open"
      class="fixed inset-0 z-50 flex items-center justify-center p-4"
      style="background: rgba(10, 12, 18, 0.45); backdrop-filter: blur(4px)"
      @click.self="!submitting && emit('close')"
    >
      <div
        class="w-full max-w-[420px] rounded-[16px] border p-5"
        style="background: var(--bg-elevated); border-color: var(--border-hairline); box-shadow: var(--shadow-2)"
      >
        <div class="flex items-center justify-between mb-4">
          <h3 class="m-0 text-[15px] font-semibold" style="color: var(--text-primary)">新建用户</h3>
          <button
            type="button"
            class="kfr-icon-btn !w-7 !h-7"
            :disabled="submitting"
            aria-label="关闭"
            @click="emit('close')"
          >
            <X :size="15" />
          </button>
        </div>

        <form class="flex flex-col gap-3.5" @submit.prevent="handleSubmit">
          <div class="flex flex-col gap-1.5">
            <label for="new-username" class="text-[12px] font-medium" style="color: var(--text-secondary)">
              用户名
            </label>
            <input
              id="new-username"
              v-model="username"
              type="text"
              placeholder="例如 alice"
              class="kfr-input"
              :disabled="submitting"
            />
          </div>

          <div class="flex flex-col gap-1.5">
            <label for="new-password" class="text-[12px] font-medium" style="color: var(--text-secondary)">
              初始密码
            </label>
            <input
              id="new-password"
              v-model="password"
              type="password"
              placeholder="至少 8 位密码"
              class="kfr-input"
              :disabled="submitting"
            />
          </div>

          <label class="flex items-center gap-2 text-[13px] cursor-pointer select-none pt-1">
            <input v-model="isAdmin" type="checkbox" class="accent-[var(--accent)]" :disabled="submitting" />
            <span style="color: var(--text-primary)">授予管理员权限</span>
          </label>

          <div class="flex justify-end gap-2 mt-2">
            <button
              type="button"
              class="kfr-btn kfr-btn-secondary"
              :disabled="submitting"
              @click="emit('close')"
            >
              取消
            </button>
            <button type="submit" class="kfr-btn kfr-btn-primary" :disabled="submitting">
              {{ submitting ? '创建中…' : '创建用户' }}
            </button>
          </div>
        </form>
      </div>
    </div>
  </Teleport>
</template>
