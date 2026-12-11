<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { RefreshCw, Save, Search } from 'lucide-vue-next'
import { ApiError, api } from '@/api/client'
import type { AdminAuditLog, AdminSettings } from '@/api/types'
import { useToast } from '@/composables/useToast'
import { formatDateTime } from '@/utils/format'

const toast = useToast()

const activeTab = ref<'audit' | 'settings'>('audit')
const logs = ref<AdminAuditLog[]>([])
const loading = ref(true)
const searchQuery = ref('')
const actionFilter = ref('all')

// 系统设置表单
const savedSettings = ref<AdminSettings>({
  allow_register: false,
  relay_max_mbps_per_session: 200,
})
const formSettings = ref<AdminSettings>({
  allow_register: false,
  relay_max_mbps_per_session: 200,
})
const savingSettings = ref(false)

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
      item.actor || item.actor_username || item.actor_user_id || '',
      item.action,
      item.target || item.target_id || '',
      item.detail || '',
      item.ip || '',
    ]
      .join(' ')
      .toLowerCase()
      .includes(q)
  })
})

const isSettingsDirty = computed(
  () =>
    formSettings.value.allow_register !== savedSettings.value.allow_register ||
    formSettings.value.relay_max_mbps_per_session !== savedSettings.value.relay_max_mbps_per_session,
)

function logActor(item: AdminAuditLog): string {
  return item.actor || item.actor_username || item.actor_user_id || '系统'
}

function logTarget(item: AdminAuditLog): string {
  return item.target || item.target_id || '—'
}

async function loadData(): Promise<void> {
  loading.value = true
  try {
    const [auditList, settings] = await Promise.all([api.getAuditLogs(), api.getSettings()])
    logs.value = auditList
    savedSettings.value = { ...settings }
    formSettings.value = { ...settings }
  } catch (err) {
    toast.error(err instanceof ApiError ? err.message : '加载审计日志与设置失败')
  } finally {
    loading.value = false
  }
}

async function handleSaveSettings(): Promise<void> {
  const mbps = Number(formSettings.value.relay_max_mbps_per_session)
  if (!Number.isFinite(mbps) || mbps < 1) {
    toast.error('单会话限速必须为大于 0 的整数（Mbps）')
    return
  }
  savingSettings.value = true
  try {
    const updated = await api.updateSettings({
      allow_register: formSettings.value.allow_register,
      relay_max_mbps_per_session: Math.round(mbps),
    })
    savedSettings.value = { ...updated }
    formSettings.value = { ...updated }
    toast.success('服务端策略已保存并生效')
  } catch (err) {
    toast.error(err instanceof ApiError ? err.message : '保存系统设置失败')
  } finally {
    savingSettings.value = false
  }
}

onMounted(() => {
  loadData()
})
</script>

<template>
  <div class="flex flex-col gap-5">
    <!-- 顶部切换栏 -->
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div class="kfr-seg" role="tablist" aria-label="审计与设置切换">
        <button
          type="button"
          role="tab"
          :aria-selected="activeTab === 'audit'"
          :class="{ active: activeTab === 'audit' }"
          @click="activeTab = 'audit'"
        >
          审计日志（{{ logs.length }}）
        </button>
        <button
          type="button"
          role="tab"
          :aria-selected="activeTab === 'settings'"
          :class="{ active: activeTab === 'settings' }"
          @click="activeTab = 'settings'"
        >
          系统设置
        </button>
      </div>

      <div v-if="activeTab === 'audit'" class="flex flex-wrap items-center gap-2">
        <div class="relative w-56">
          <Search
            :size="14"
            class="absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none"
            style="color: var(--text-tertiary)"
          />
          <input
            v-model="searchQuery"
            type="search"
            placeholder="搜索操作者、目标或详情"
            class="kfr-input !h-8 !pl-8 !text-[12px]"
          />
        </div>

        <select
          v-model="actionFilter"
          class="kfr-input !w-auto !h-8 !text-[12px] !pr-7"
          aria-label="按操作类型筛选"
        >
          <option value="all">全部操作</option>
          <option v-for="act in actionOptions" :key="act" :value="act">{{ act }}</option>
        </select>

        <button type="button" class="kfr-btn kfr-btn-secondary kfr-btn-sm" :disabled="loading" @click="loadData">
          <RefreshCw :size="14" :class="{ 'animate-spin': loading }" />
          <span>刷新</span>
        </button>
      </div>
    </div>

    <!-- 审计日志表 -->
    <div v-if="activeTab === 'audit'" class="kfr-panel overflow-hidden">
      <div class="overflow-x-auto">
        <table class="kfr-table">
          <thead>
            <tr>
              <th>时间</th>
              <th>操作者</th>
              <th>操作类型</th>
              <th>目标</th>
              <th>详情</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="loading && logs.length === 0">
              <td colspan="5" class="text-center py-10" style="color: var(--text-tertiary)">正在加载审计日志…</td>
            </tr>
            <tr v-else-if="filteredLogs.length === 0">
              <td colspan="5" class="text-center py-10" style="color: var(--text-tertiary)">暂无匹配的审计记录</td>
            </tr>
            <tr v-for="item in filteredLogs" :key="item.id">
              <td class="font-mono-kfr text-[12px] whitespace-nowrap" style="color: var(--text-secondary)">
                {{ formatDateTime(item.created_at_unix ?? item.created_at) }}
              </td>
              <td class="font-medium whitespace-nowrap" style="color: var(--text-primary)">
                {{ logActor(item) }}
              </td>
              <td>
                <code
                  class="font-mono-kfr text-[11px] px-2 py-0.5 rounded-[6px]"
                  style="background: var(--bg-subtle); color: var(--text-primary)"
                >
                  {{ item.action }}
                </code>
              </td>
              <td class="font-mono-kfr text-[12px]" style="color: var(--text-secondary)">
                {{ logTarget(item) }}
              </td>
              <td class="text-[12px] max-w-[380px] truncate" style="color: var(--text-secondary)" :title="item.detail">
                {{ item.detail || '—' }}
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <!-- 系统设置表单 -->
    <div v-else class="kfr-panel p-5 lg:p-6 max-w-[680px]">
      <form class="flex flex-col gap-6" @submit.prevent="handleSaveSettings">
        <!-- 注册开关 -->
        <div
          class="flex items-center justify-between gap-4 pb-5 border-b"
          style="border-color: var(--border-hairline)"
        >
          <div class="min-w-0">
            <div class="text-[14px] font-medium" style="color: var(--text-primary)">开放用户自助注册</div>
            <div class="text-[12px] mt-1" style="color: var(--text-secondary)">
              关闭时仅允许通过管理员签发的有效邀请码注册新账号
            </div>
          </div>

          <button
            type="button"
            role="switch"
            :aria-checked="formSettings.allow_register"
            class="relative inline-flex items-center w-11 h-6 rounded-full border-0 cursor-pointer shrink-0 transition-colors duration-150"
            :style="{
              background: formSettings.allow_register ? 'var(--accent)' : 'var(--border-strong)',
            }"
            @click="formSettings.allow_register = !formSettings.allow_register"
          >
            <span
              class="inline-block w-4.5 h-4.5 rounded-full bg-white shadow transition-transform duration-150"
              :style="{
                transform: formSettings.allow_register ? 'translateX(22px)' : 'translateX(3px)',
              }"
            />
          </button>
        </div>

        <!-- 单会话限速 -->
        <div class="flex flex-col gap-2.5">
          <div>
            <label
              for="relay-max-mbps"
              class="block text-[14px] font-medium"
              style="color: var(--text-primary)"
            >
              单会话中继限速上限（Mbps）
            </label>
            <p class="m-0 mt-1 text-[12px]" style="color: var(--text-secondary)">
              限制单个中继转发会话的峰值带宽，高刷 144Hz/4K 串流建议设为 100 Mbps 及以上
            </p>
          </div>

          <div class="flex flex-wrap items-center gap-2 mt-1">
            <input
              id="relay-max-mbps"
              v-model.number="formSettings.relay_max_mbps_per_session"
              type="number"
              min="1"
              max="10000"
              class="kfr-input !w-36 tabular font-mono-kfr"
              :disabled="savingSettings"
            />
            <span class="text-[12px]" style="color: var(--text-tertiary)">Mbps</span>
            <div class="flex items-center gap-1.5 ml-2">
              <button
                v-for="preset in mbpsPresets"
                :key="preset"
                type="button"
                class="kfr-btn kfr-btn-sm tabular"
                :class="
                  formSettings.relay_max_mbps_per_session === preset ? 'kfr-btn-primary' : 'kfr-btn-secondary'
                "
                @click="formSettings.relay_max_mbps_per_session = preset"
              >
                {{ preset }}
              </button>
            </div>
          </div>
        </div>

        <!-- 提交按钮 -->
        <div
          class="flex items-center justify-between pt-4 border-t"
          style="border-color: var(--border-hairline)"
        >
          <span class="text-[12px]" style="color: var(--text-tertiary)">
            {{ isSettingsDirty ? '有未保存的更改' : '当前配置与服务端一致' }}
          </span>
          <div class="flex items-center gap-2">
            <button
              v-if="isSettingsDirty"
              type="button"
              class="kfr-btn kfr-btn-secondary"
              :disabled="savingSettings"
              @click="formSettings = { ...savedSettings }"
            >
              重置
            </button>
            <button
              type="submit"
              class="kfr-btn kfr-btn-primary"
              :disabled="!isSettingsDirty || savingSettings"
            >
              <Save :size="14" />
              <span>{{ savingSettings ? '保存中…' : '保存更改' }}</span>
            </button>
          </div>
        </div>
      </form>
    </div>
  </div>
</template>
