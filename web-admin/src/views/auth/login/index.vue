<!-- KenFutRemote 管理后台登录页 -->
<template>
  <div class="flex w-full h-screen">
    <LoginLeftView />

    <div class="relative flex-1">
      <AuthTopBar />

      <div class="auth-right-wrap">
        <div class="form">
          <h3 class="title">{{ $t('login.title') }}</h3>
          <p class="sub-title">{{ $t('login.subTitle') }}</p>

          <ElForm
            ref="formRef"
            :model="formData"
            :rules="rules"
            style="margin-top: 28px"
            @keyup.enter="handleSubmit"
          >
            <ElFormItem prop="username">
              <ElInput
                v-model.trim="formData.username"
                class="custom-height"
                placeholder="管理员用户名"
                autocomplete="username"
                :disabled="loading"
              />
            </ElFormItem>

            <ElFormItem prop="password">
              <ElInput
                v-model="formData.password"
                class="custom-height"
                placeholder="登录密码"
                type="password"
                autocomplete="current-password"
                show-password
                :disabled="loading"
              />
            </ElFormItem>

            <ElFormItem v-if="showTotp" prop="totp_code">
              <ElInput
                ref="totpInputRef"
                v-model.trim="formData.totp_code"
                class="custom-height font-mono-kfr"
                placeholder="6 位两步验证码（TOTP）"
                maxlength="8"
                autocomplete="one-time-code"
                :disabled="loading"
              />
            </ElFormItem>

            <div class="flex justify-end mb-4">
              <ElButton link type="primary" size="small" @click="showTotp = !showTotp">
                {{ showTotp ? '隐藏两步验证码' : '使用两步验证码登录' }}
              </ElButton>
            </div>

            <ElAlert
              v-if="errorMessage"
              :title="errorMessage"
              type="error"
              show-icon
              :closable="false"
              class="mb-4"
            />

            <ElButton
              class="w-full custom-height"
              type="primary"
              :loading="loading"
              @click="handleSubmit"
            >
              登录控制台
            </ElButton>

            <p class="mt-6 text-xs text-g-500 text-center">
              首次部署或忘记密码请运行
              <code class="font-mono-kfr px-1.5 py-0.5 rounded bg-g-200">
                kfrs admin reset-password
              </code>
              设置密码，服务端地址与公钥可通过
              <code class="font-mono-kfr px-1.5 py-0.5 rounded bg-g-200">kfrs admin info</code>
              查看
            </p>
          </ElForm>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
  import { ElMessage, type FormInstance, type FormRules } from 'element-plus'
  import { ApiError, api as kfrApi } from '@/api/kfr-client'
  import { useUserStore } from '@/store/modules/user'

  defineOptions({ name: 'Login' })

  const router = useRouter()
  const route = useRoute()
  const userStore = useUserStore()

  const formRef = ref<FormInstance>()
  const totpInputRef = ref<{ focus: () => void } | null>(null)
  const loading = ref(false)
  const showTotp = ref(false)
  const errorMessage = ref('')

  const formData = reactive({
    username: 'admin',
    password: '',
    totp_code: ''
  })

  const rules: FormRules = {
    username: [{ required: true, message: '请输入管理员用户名', trigger: 'blur' }],
    password: [{ required: true, message: '请输入登录密码', trigger: 'blur' }]
  }

  async function handleSubmit(): Promise<void> {
    if (!formRef.value) return
    errorMessage.value = ''

    const valid = await formRef.value.validate().catch(() => false)
    if (!valid) return

    loading.value = true
    try {
      const { token, user } = await kfrApi.login({
        username: formData.username,
        password: formData.password,
        totp_code: showTotp.value ? formData.totp_code.trim() || undefined : undefined
      })

      userStore.setToken(token)
      userStore.setUserInfo({
        userId: 1,
        userName: user.username,
        roles: ['R_SUPER', 'R_ADMIN'],
        buttons: [],
        email: '',
        avatar: ''
      })
      userStore.setLoginStatus(true)

      ElMessage.success('登录成功')
      const redirect = typeof route.query.redirect === 'string' ? route.query.redirect : '/'
      await router.replace(redirect)
    } catch (err) {
      if (err instanceof ApiError) {
        errorMessage.value = err.message
        if (err.totpRequired) {
          showTotp.value = true
          void nextTick(() => totpInputRef.value?.focus())
        }
      } else {
        errorMessage.value = '登录失败，请检查账号凭据或服务端状态'
      }
    } finally {
      loading.value = false
    }
  }
</script>

<style scoped>
  @import './style.css';
</style>
