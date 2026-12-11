<script setup lang="ts">
import { nextTick, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { AlertCircle, Eye, EyeOff, KeyRound, Lock, Moon, Sun, User } from 'lucide-vue-next'
import BrandLogo from '@/components/BrandLogo.vue'
import { ApiError, api } from '@/api/client'
import { useTheme } from '@/composables/useTheme'
import { useToast } from '@/composables/useToast'

const route = useRoute()
const router = useRouter()
const { theme, toggleTheme } = useTheme()
const toast = useToast()

const username = ref('admin')
const password = ref('')
const totpCode = ref('')
const showPassword = ref(false)
const showTotp = ref(false)
const submitting = ref(false)
const errorMessage = ref('')
const totpInputRef = ref<HTMLInputElement | null>(null)

async function handleSubmit(): Promise<void> {
  errorMessage.value = ''
  if (!username.value.trim() || !password.value) {
    errorMessage.value = '请输入用户名和密码'
    return
  }

  submitting.value = true
  try {
    await api.login({
      username: username.value,
      password: password.value,
      totp_code: showTotp.value ? totpCode.value : undefined,
    })
    toast.success('登录成功')
    const redirect = typeof route.query.redirect === 'string' ? route.query.redirect : '/overview'
    await router.replace(redirect)
  } catch (err) {
    if (err instanceof ApiError) {
      if (err.totpRequired && !showTotp.value) {
        showTotp.value = true
        errorMessage.value = err.message
        await nextTick()
        totpInputRef.value?.focus()
      } else {
        errorMessage.value = err.message
      }
    } else {
      errorMessage.value = '登录失败，请检查账号凭据或服务端状态'
    }
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <div
    class="min-h-full flex flex-col items-center justify-center p-4 relative"
    style="background: var(--bg-window)"
  >
    <!-- 右上角主题切换 -->
    <div class="fixed top-4 right-4">
      <button
        type="button"
        class="kfr-icon-btn border"
        style="background: var(--bg-elevated); border-color: var(--border-hairline); box-shadow: var(--shadow-1)"
        :title="theme === 'light' ? '切换深色主题' : '切换浅色主题'"
        :aria-label="theme === 'light' ? '切换深色主题' : '切换浅色主题'"
        @click="toggleTheme"
      >
        <Moon v-if="theme === 'light'" :size="16" />
        <Sun v-else :size="16" />
      </button>
    </div>

    <!-- 登录卡片 -->
    <div
      class="w-full max-w-[396px] rounded-[16px] border p-7"
      style="background: var(--bg-elevated); border-color: var(--border-hairline); box-shadow: var(--shadow-2)"
    >
      <div class="flex items-center gap-3 mb-6">
        <div
          class="w-10 h-10 rounded-[10px] grid place-items-center border"
          style="background: var(--bg-subtle); border-color: var(--border-hairline)"
        >
          <BrandLogo :size="24" />
        </div>
        <div>
          <h1 class="m-0 text-[17px] font-semibold tracking-tight" style="color: var(--text-primary)">
            KenFutRemote 管理后台
          </h1>
          <p class="m-0 mt-0.5 text-[12px]" style="color: var(--text-secondary)">
            登录以管理设备、中继会话与服务端策略
          </p>
        </div>
      </div>

      <form class="flex flex-col gap-4" @submit.prevent="handleSubmit">
        <div class="flex flex-col gap-1.5">
          <label for="login-username" class="text-[12px] font-medium" style="color: var(--text-secondary)">
            管理员账号
          </label>
          <div class="relative">
            <User
              :size="15"
              class="absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
              style="color: var(--text-tertiary)"
            />
            <input
              id="login-username"
              v-model="username"
              type="text"
              autocomplete="username"
              placeholder="输入用户名"
              class="kfr-input !h-9 !pl-9"
              :disabled="submitting"
            />
          </div>
        </div>

        <div class="flex flex-col gap-1.5">
          <label for="login-password" class="text-[12px] font-medium" style="color: var(--text-secondary)">
            登录密码
          </label>
          <div class="relative">
            <Lock
              :size="15"
              class="absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
              style="color: var(--text-tertiary)"
            />
            <input
              id="login-password"
              v-model="password"
              :type="showPassword ? 'text' : 'password'"
              autocomplete="current-password"
              placeholder="输入密码"
              class="kfr-input !h-9 !pl-9 !pr-9"
              :disabled="submitting"
            />
            <button
              type="button"
              class="kfr-icon-btn !w-7 !h-7 absolute right-1 top-1/2 -translate-y-1/2"
              :aria-label="showPassword ? '隐藏密码' : '显示密码'"
              @click="showPassword = !showPassword"
            >
              <EyeOff v-if="showPassword" :size="15" />
              <Eye v-else :size="15" />
            </button>
          </div>
        </div>

        <!-- 两步验证输入 -->
        <div v-if="showTotp" class="flex flex-col gap-1.5">
          <label for="login-totp" class="text-[12px] font-medium" style="color: var(--text-secondary)">
            两步验证码（TOTP）
          </label>
          <div class="relative">
            <KeyRound
              :size="15"
              class="absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
              style="color: var(--text-tertiary)"
            />
            <input
              id="login-totp"
              ref="totpInputRef"
              v-model="totpCode"
              type="text"
              inputmode="numeric"
              maxlength="8"
              autocomplete="one-time-code"
              placeholder="输入 6 位动态验证码"
              class="kfr-input !h-9 !pl-9 font-mono-kfr tracking-widest"
              :disabled="submitting"
            />
          </div>
        </div>

        <div class="flex items-center justify-end">
          <button
            type="button"
            class="border-0 bg-transparent p-0 text-[12px] cursor-pointer"
            style="color: var(--accent-text)"
            @click="showTotp = !showTotp"
          >
            {{ showTotp ? '隐藏两步验证码' : '使用两步验证码登录' }}
          </button>
        </div>

        <!-- 错误提示 -->
        <div
          v-if="errorMessage"
          class="flex items-start gap-2 px-3 py-2.5 rounded-[8px] text-[12px]"
          style="background: var(--danger-bg); color: var(--danger)"
        >
          <AlertCircle :size="15" class="shrink-0 mt-0.5" />
          <span>{{ errorMessage }}</span>
        </div>

        <button type="submit" class="kfr-btn kfr-btn-primary kfr-btn-lg w-full mt-1" :disabled="submitting">
          {{ submitting ? '正在验证…' : '登录控制台' }}
        </button>
      </form>
    </div>

    <p class="mt-5 text-[12px]" style="color: var(--text-tertiary)">
      首次部署密码可通过 <code class="font-mono-kfr px-1.5 py-0.5 rounded" style="background: var(--bg-subtle)">kfrs admin info</code> 查看
    </p>
  </div>
</template>
