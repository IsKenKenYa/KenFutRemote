<!-- 审计日志与系统设置 -->
<template>
  <div class="art-card min-w-0 p-5">
    <div class="flex flex-wrap items-center justify-between gap-3 mb-4">
      <ElTabs v-model="activeTab" class="!mb-0">
        <ElTabPane :label="`审计日志（${logs.length}）`" name="audit" />
        <ElTabPane label="系统设置" name="settings" />
      </ElTabs>

      <div v-if="activeTab === 'audit'" class="flex flex-wrap items-center gap-2">
        <ElInput
          v-model="searchQuery"
          clearable
          placeholder="搜索操作者、目标或详情"
          style="width: 220px"
        >
          <template #prefix>
            <ArtSvgIcon icon="ri:search-line" class="text-g-500" />
          </template>
        </ElInput>

        <ElSelect v-model="actionFilter" style="width: 160px">
          <ElOption label="全部操作" value="all" />
          <ElOption v-for="act in actionOptions" :key="act" :label="act" :value="act" />
        </ElSelect>

        <ElButton :loading="loading" @click="loadData">
          <ArtSvgIcon icon="ri:refresh-line" class="mr-1" />
          刷新
        </ElButton>
      </div>
    </div>

    <!-- 审计日志表格 -->
    <ElTable v-if="activeTab === 'audit'" v-loading="loading" :data="pagedLogs" class="w-full" stripe>
      <ElTableColumn label="时间" width="180">
        <template #default="{ row }">
          <span class="font-mono-kfr text-xs text-g-600">
            {{ formatDateTime(row.created_at_unix ?? row.created_at) }}
          </span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="操作者" width="140">
        <template #default="{ row }">
          <span class="font-medium text-g-900">{{ logActor(row) }}</span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="操作类型" width="180">
        <template #default="{ row }">
          <code class="font-mono-kfr text-xs px-2 py-0.5 rounded bg-g-200 text-g-900">
            {{ row.action }}
          </code>
        </template>
      </ElTableColumn>

      <ElTableColumn label="目标" min-width="160">
        <template #default="{ row }">
          <span class="font-mono-kfr text-xs text-g-700">{{ logTarget(row) }}</span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="详情" min-width="260" show-overflow-tooltip>
        <template #default="{ row }">
          <span class="text-xs text-g-600">{{ row.detail || '—' }}</span>
        </template>
      </ElTableColumn>
    </ElTable>
    <!-- 系统设置表单 -->
    <div v-else class="max-w-[640px] pt-2">
      <section class="pb-5 mb-5 border-b border-b-d" aria-labelledby="kfr-connection-heading">
        <h2 id="kfr-connection-heading" class="mb-3 text-sm font-medium text-g-900">连接信息</h2>
        <div v-for="{ key, label } in connectionFields" :key="key" class="mb-2 last:mb-0">
          <label :for="`kfr-${key}`" class="mb-1 block text-xs text-g-600">{{ label }}</label>
          <div class="flex items-center gap-2">
            <ElInput
              :id="`kfr-${key}`"
              :model-value="overview?.[key] ?? ''"
              class="min-w-0 font-mono-kfr"
              placeholder="—"
              size="small"
              readonly
            />
            <ElButton
              size="small"
              :disabled="!overview?.[key]"
              :aria-label="`${copiedKey === key ? '已复制' : '复制'}${label}`"
              @click="copyConnectionField(key, label)"
            >
              {{ copiedKey === key ? '已复制' : '复制' }}
            </ElButton>
          </div>
        </div>
      </section>
      <ElForm :model="formSettings" label-position="top">
        <div class="flex items-center justify-between gap-4 pb-5 mb-5 border-b border-b-d">
          <div>
            <div class="text-sm font-medium text-g-900">开放用户自助注册</div>
            <div class="text-xs text-g-600 mt-1">
              关闭时仅允许通过管理员签发的有效邀请码注册新账号
            </div>
          </div>
          <ElSwitch v-model="formSettings.allow_register" :disabled="saving" />
        </div>

        <ElFormItem label="单会话中继限速上限（Mbps）">
          <div class="flex flex-wrap items-center gap-2.5">
            <ElInputNumber
              v-model="formSettings.relay_max_mbps_per_session"
              :min="1"
              :max="10000"
              :disabled="saving"
            />
            <span class="text-xs text-g-500">Mbps</span>
            <div class="flex items-center gap-1.5 ml-2">
              <ElButton
                v-for="preset in mbpsPresets"
                :key="preset"
                size="small"
                :type="formSettings.relay_max_mbps_per_session === preset ? 'primary' : 'default'"
                plain
                @click="formSettings.relay_max_mbps_per_session = preset"
              >
                {{ preset }}
              </ElButton>
            </div>
          </div>
          <div class="text-xs text-g-500 mt-1.5 w-full">
            限制单个中继转发会话的峰值带宽，高刷 144Hz/4K 串流建议设为 100 Mbps 及以上
          </div>
        </ElFormItem>

        <div class="flex items-center justify-between pt-5 mt-5 border-t border-t-d">
          <span class="text-xs text-g-500">
            {{ isSettingsDirty ? '有未保存的更改' : '当前配置与服务端一致' }}
          </span>
          <div class="flex items-center gap-2">
            <ElButton v-if="isSettingsDirty" :disabled="saving" @click="resetSettings">重置</ElButton>
            <ElButton
              type="primary"
              :disabled="!isSettingsDirty"
              :loading="saving"
              @click="handleSaveSettings"
            >
              保存更改
            </ElButton>
          </div>
        </div>
      </ElForm>

      <!-- 两步验证（TOTP）安全设置 -->
      <section class="pt-6 mt-6 border-t border-t-d" aria-labelledby="kfr-totp-heading">
        <div class="flex items-center justify-between gap-3 mb-3">
          <div>
            <h2 id="kfr-totp-heading" class="text-sm font-medium text-g-900">两步验证（TOTP）</h2>
            <p class="text-xs text-g-600 mt-1">
              为当前账号（{{ profile?.username || 'admin' }}）启用基于时间的一次性动态验证码
            </p>
          </div>
          <span
            class="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs font-medium"
            :class="totpEnabled ? 'bg-success/10 text-success' : 'bg-g-200 text-g-600'"
          >
            {{ totpEnabled ? '已启用' : '未启用' }}
          </span>
        </div>

        <div v-if="!totpEnabled">
          <div v-if="!totpSetup">
            <ElButton type="primary" plain :loading="totpBusy" @click="handleStartTotpSetup">
              配置两步验证
            </ElButton>
          </div>
          <div v-else class="rounded-xl border border-full-d bg-g-100/60 p-4 flex flex-col gap-3">
            <div>
              <label for="kfr-totp-secret" class="mb-1 block text-xs text-g-600">密钥（Base32）</label>
              <div class="flex items-center gap-2">
                <ElInput
                  id="kfr-totp-secret"
                  :model-value="totpSetup.secret"
                  class="min-w-0 font-mono-kfr"
                  size="small"
                  readonly
                />
                <ElButton size="small" @click="copyTotpField(totpSetup.secret, 'secret', '密钥')">
                  {{ copiedTotpField === 'secret' ? '已复制' : '复制' }}
                </ElButton>
              </div>
            </div>

            <div>
              <label for="kfr-totp-uri" class="mb-1 block text-xs text-g-600">验证器 URI（otpauth://）</label>
              <div class="flex items-center gap-2">
                <ElInput
                  id="kfr-totp-uri"
                  :model-value="totpSetup.otpauth_uri"
                  class="min-w-0 font-mono-kfr"
                  size="small"
                  readonly
                />
                <ElButton size="small" @click="copyTotpField(totpSetup.otpauth_uri, 'uri', '验证器 URI')">
                  {{ copiedTotpField === 'uri' ? '已复制' : '复制' }}
                </ElButton>
              </div>
            </div>

            <div>
              <label for="kfr-totp-verify" class="mb-1 block text-xs text-g-600">输入验证器生成的 6 位验证码</label>
              <div class="flex flex-wrap items-center gap-2">
                <ElInput
                  id="kfr-totp-verify"
                  v-model.trim="totpVerifyCode"
                  class="font-mono-kfr"
                  style="width: 180px"
                  maxlength="6"
                  placeholder="6 位数字验证码"
                  autocomplete="one-time-code"
                  :disabled="totpBusy"
                  @keyup.enter="handleEnableTotp"
                />
                <ElButton type="primary" :loading="totpBusy" @click="handleEnableTotp">
                  验证并启用
                </ElButton>
                <ElButton :disabled="totpBusy" @click="cancelTotpSetup">取消</ElButton>
              </div>
            </div>
          </div>
        </div>

        <div v-else class="rounded-xl border border-full-d bg-g-100/60 p-4 flex flex-col gap-3">
          <div class="text-xs text-g-600">停用两步验证前，请输入当前登录密码或 6 位动态验证码进行确认：</div>
          <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
            <ElInput
              v-model="disablePassword"
              type="password"
              show-password
              placeholder="当前登录密码（选填）"
              autocomplete="current-password"
              :disabled="totpBusy"
            />
            <ElInput
              v-model.trim="disableCode"
              class="font-mono-kfr"
              maxlength="6"
              placeholder="6 位动态验证码（选填）"
              autocomplete="one-time-code"
              :disabled="totpBusy"
            />
          </div>
          <div class="flex justify-end">
            <ElButton type="danger" plain :loading="totpBusy" @click="handleDisableTotp">
              停用两步验证
            </ElButton>
          </div>
        </div>
      </section>
    </div>
    <ElPagination
      v-if="activeTab === 'audit'"
      v-model:current-page="auditPage"
      v-model:page-size="auditPageSize"
      :page-sizes="tablePageSizes"
      :total="filteredLogs.length"
      :pager-count="5"
      layout="total, sizes, prev, pager, next"
      size="small"
      class="mt-4 flex-wrap"
    />
  </div>
</template>

<script setup lang="ts">
  import { ElMessage } from 'element-plus'
  import { useRoute } from 'vue-router'
  import { ApiError, api as kfrApi } from '@/api/kfr-client'
  import type {
    AdminAuditLog,
    AdminOverview,
    AdminSettings,
    AuthUserProfile,
    TotpSetupResponse
  } from '@/api/kfr-types'
  import { tablePageSizes, useTablePagination } from '@/hooks/core/useTablePagination'
  import { copyText } from '@/utils/clipboard'
  import { formatDateTime } from '@/utils/kfr-format'

  defineOptions({ name: 'KfrAudit' })

  const route = useRoute()
  const activeTab = ref<'audit' | 'settings'>('audit')
  watch(() => route.name, (name) => {
    activeTab.value = name === 'KfrSettings' ? 'settings' : 'audit'
  }, { immediate: true })
  const logs = ref<AdminAuditLog[]>([])
  const loading = ref(true)
  const saving = ref(false)
  const searchQuery = ref('')
  const actionFilter = ref('all')
  const overview = ref<AdminOverview>()
  const profile = ref<AuthUserProfile>()
  const totpSetup = ref<TotpSetupResponse | null>(null)
  const totpVerifyCode = ref('')
  const disablePassword = ref('')
  const disableCode = ref('')
  const totpBusy = ref(false)
  const copiedTotpField = ref<'secret' | 'uri'>()
  const totpEnabled = computed(() => Boolean(profile.value?.totp_enabled))
  const connectionFields = [
    { key: 'access_code', label: '单行接入码' },
    { key: 'signal_ws_url', label: 'WebSocket 打洞' },
    { key: 'derp_ws_url', label: 'WebSocket 二进制中继' },
    { key: 'udp_relay_addr', label: 'UDP 数据报中继' }
  ] as const
  type ConnectionKey = (typeof connectionFields)[number]['key']
  const copiedKey = ref<ConnectionKey>()
  let copyTimer: number | undefined

  const savedSettings = ref<AdminSettings>({
    allow_register: false,
    relay_max_mbps_per_session: 200
  })
  const formSettings = ref<AdminSettings>({
    allow_register: false,
    relay_max_mbps_per_session: 200
  })

  const mbpsPresets = [50, 100, 200, 500]

  const actionOptions = computed(() => {
    const set = new Set<string>()
    for (const item of logs.value) {
      if (item.action) set.add(item.action)
    }
    return Array.from(set).sort()
  })

  const filteredLogs = computed(() => {
    const q = searchQuery.value.trim().toLowerCase()
    return logs.value.filter((item) => {
      if (actionFilter.value !== 'all' && item.action !== actionFilter.value) return false
      if (!q) return true
      return [
        logActor(item),
        item.action,
        logTarget(item),
        item.target || '',
        item.detail || '',
        item.ip || ''
      ]
        .join(' ')
        .toLowerCase()
        .includes(q)
    })
  })
  const { currentPage: auditPage, pageSize: auditPageSize, pageRows: pagedLogs } =
    useTablePagination(filteredLogs)
  watch([searchQuery, actionFilter], () => { auditPage.value = 1 })

  const isSettingsDirty = computed(
    () =>
      formSettings.value.allow_register !== savedSettings.value.allow_register ||
      formSettings.value.relay_max_mbps_per_session !== savedSettings.value.relay_max_mbps_per_session
  )

  function logActor(item: AdminAuditLog): string {
    return item.actor || item.actor_username || item.actor_user_id || '系统'
  }

  function logTarget(item: AdminAuditLog): string {
    return item.target_name || item.target || '—'
  }

  function resetSettings(): void {
    formSettings.value = { ...savedSettings.value }
  }

  async function loadConnectionInfo(): Promise<void> {
    try {
      const [overviewData, meData] = await Promise.all([
        kfrApi.getOverview(),
        kfrApi.getMe().catch(() => undefined)
      ])
      overview.value = overviewData
      if (meData) profile.value = meData
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '加载连接信息失败')
    }
  }

  async function copyTotpField(value: string, key: 'secret' | 'uri', label: string): Promise<void> {
    if (!value) return
    if (!(await copyText(value))) {
      ElMessage.error('复制失败，请手动选中复制')
      return
    }
    copiedTotpField.value = key
    ElMessage.success(`已复制${label}`)
    window.clearTimeout(copyTimer)
    copyTimer = window.setTimeout(() => { copiedTotpField.value = undefined }, 1800)
  }

  async function handleStartTotpSetup(): Promise<void> {
    totpBusy.value = true
    try {
      totpSetup.value = await kfrApi.setupTotp()
      totpVerifyCode.value = ''
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '生成两步验证密钥失败')
    } finally {
      totpBusy.value = false
    }
  }

  function cancelTotpSetup(): void {
    totpSetup.value = null
    totpVerifyCode.value = ''
  }

  async function handleEnableTotp(): Promise<void> {
    const code = totpVerifyCode.value.trim()
    if (!/^\d{6}$/.test(code)) {
      ElMessage.warning('请输入 6 位数字验证码')
      return
    }
    totpBusy.value = true
    try {
      await kfrApi.enableTotp(code)
      if (profile.value) profile.value = { ...profile.value, totp_enabled: true }
      totpSetup.value = null
      totpVerifyCode.value = ''
      ElMessage.success('已启用两步验证')
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '启用两步验证失败')
    } finally {
      totpBusy.value = false
    }
  }

  async function handleDisableTotp(): Promise<void> {
    const password = disablePassword.value || undefined
    const code = disableCode.value.trim() || undefined
    if (!password && !code) {
      ElMessage.warning('请输入当前登录密码或 6 位动态验证码')
      return
    }
    totpBusy.value = true
    try {
      await kfrApi.disableTotp({ password, code })
      if (profile.value) profile.value = { ...profile.value, totp_enabled: false }
      disablePassword.value = ''
      disableCode.value = ''
      ElMessage.success('已停用两步验证')
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '停用两步验证失败')
    } finally {
      totpBusy.value = false
    }
  }

  async function copyConnectionField(key: ConnectionKey, label: string): Promise<void> {
    const value = overview.value?.[key]
    if (!value) return
    if (!(await copyText(value))) {
      ElMessage.error('复制失败，请手动选中复制')
      return
    }
    copiedKey.value = key
    ElMessage.success(`已复制${label}`)
    window.clearTimeout(copyTimer)
    copyTimer = window.setTimeout(() => { copiedKey.value = undefined }, 1800)
  }

  async function loadData(): Promise<void> {
    loading.value = true
    void loadConnectionInfo()
    try {
      const [auditList, settings] = await Promise.all([kfrApi.getAuditLogs(), kfrApi.getSettings()])
      logs.value = auditList
      savedSettings.value = { ...settings }
      formSettings.value = { ...settings }
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '加载审计日志与设置失败')
    } finally {
      loading.value = false
    }
  }

  async function handleSaveSettings(): Promise<void> {
    const mbps = Number(formSettings.value.relay_max_mbps_per_session)
    if (!Number.isFinite(mbps) || mbps < 1) {
      ElMessage.warning('单会话限速必须为大于 0 的整数（Mbps）')
      return
    }
    saving.value = true
    try {
      const updated = await kfrApi.updateSettings({
        allow_register: formSettings.value.allow_register,
        relay_max_mbps_per_session: Math.round(mbps)
      })
      savedSettings.value = { ...updated }
      formSettings.value = { ...updated }
      ElMessage.success('服务端策略已保存并生效')
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '保存系统设置失败')
    } finally {
      saving.value = false
    }
  }

  onMounted(() => {
    loadData()
  })
  onBeforeUnmount(() => window.clearTimeout(copyTimer))
</script>
