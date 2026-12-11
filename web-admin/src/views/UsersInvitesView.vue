<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { Check, Copy, Plus, RefreshCw, Search, Trash2, UserCheck, UserX } from 'lucide-vue-next'
import ConfirmModal from '@/components/ConfirmModal.vue'
import CreateInviteModal from '@/components/CreateInviteModal.vue'
import CreateUserModal from '@/components/CreateUserModal.vue'
import StatusPill from '@/components/StatusPill.vue'
import { ApiError, api } from '@/api/client'
import type { AdminInvite, AdminUser } from '@/api/types'
import { useClipboard } from '@/composables/useClipboard'
import { useToast } from '@/composables/useToast'
import { formatDateTime } from '@/utils/format'

const toast = useToast()
const { copiedKey, copy } = useClipboard()

const activeTab = ref<'users' | 'invites'>('users')
const users = ref<AdminUser[]>([])
const invites = ref<AdminInvite[]>([])
const loading = ref(true)
const searchQuery = ref('')

const userModalOpen = ref(false)
const inviteModalOpen = ref(false)

const pendingToggleUser = ref<AdminUser | null>(null)
const pendingDeleteInvite = ref<AdminInvite | null>(null)
const actionLoading = ref(false)

function isUserDisabled(user: AdminUser): boolean {
  if (typeof user.disabled === 'boolean') return user.disabled
  if (typeof user.enabled === 'boolean') return !user.enabled
  return user.status === 'disabled'
}

function isUserAdmin(user: AdminUser): boolean {
  return Boolean(user.is_admin) || user.role === 'admin'
}

function inviteStatus(invite: AdminInvite): { tone: 'online' | 'warning' | 'offline'; label: string } {
  if (invite.revoked) return { tone: 'offline', label: '已撤销' }
  if (invite.max_uses > 0 && invite.used_count >= invite.max_uses) {
    return { tone: 'offline', label: '已用完' }
  }
  const exp = invite.expires_at_unix ?? invite.expires_at
  if (exp) {
    const ms = typeof exp === 'number' ? (exp < 1e12 ? exp * 1000 : exp) : Date.parse(String(exp))
    if (!Number.isNaN(ms) && ms > 0 && ms < Date.now()) {
      return { tone: 'warning', label: '已过期' }
    }
  }
  return { tone: 'online', label: '可用' }
}

const filteredUsers = computed(() => {
  const q = searchQuery.value.trim().toLowerCase()
  if (!q) return users.value
  return users.value.filter((item) => [item.username, item.id, item.role || ''].join(' ').toLowerCase().includes(q))
})

const filteredInvites = computed(() => {
  const q = searchQuery.value.trim().toLowerCase()
  if (!q) return invites.value
  return invites.value.filter((item) => [item.code, item.note || ''].join(' ').toLowerCase().includes(q))
})

async function loadData(): Promise<void> {
  loading.value = true
  try {
    const [userList, inviteList] = await Promise.all([api.getUsers(), api.getInvites()])
    users.value = userList
    invites.value = inviteList
  } catch (err) {
    toast.error(err instanceof ApiError ? err.message : '加载用户与邀请码失败')
  } finally {
    loading.value = false
  }
}

async function confirmToggleUser(): Promise<void> {
  if (!pendingToggleUser.value) return
  actionLoading.value = true
  const target = pendingToggleUser.value
  const nextDisabled = !isUserDisabled(target)
  try {
    await api.patchUser(target.id, {
      disabled: nextDisabled,
      enabled: !nextDisabled,
    })
    toast.success(nextDisabled ? `已停用用户 ${target.username}` : `已启用用户 ${target.username}`)
    pendingToggleUser.value = null
    await loadData()
  } catch (err) {
    toast.error(err instanceof ApiError ? err.message : '更新用户状态失败')
  } finally {
    actionLoading.value = false
  }
}

async function confirmDeleteInvite(): Promise<void> {
  if (!pendingDeleteInvite.value) return
  actionLoading.value = true
  const target = pendingDeleteInvite.value
  try {
    await api.deleteInvite(target.code)
    invites.value = invites.value.filter((item) => item.code !== target.code)
    toast.success(`已删除邀请码 ${target.code}`)
    pendingDeleteInvite.value = null
  } catch (err) {
    toast.error(err instanceof ApiError ? err.message : '删除邀请码失败')
  } finally {
    actionLoading.value = false
  }
}

onMounted(() => {
  loadData()
})
</script>

<template>
  <div class="flex flex-col gap-5">
    <!-- 顶部切换与操作栏 -->
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div class="kfr-seg" role="tablist" aria-label="用户与邀请码切换">
        <button
          type="button"
          role="tab"
          :aria-selected="activeTab === 'users'"
          :class="{ active: activeTab === 'users' }"
          @click="activeTab = 'users'"
        >
          用户管理（{{ users.length }}）
        </button>
        <button
          type="button"
          role="tab"
          :aria-selected="activeTab === 'invites'"
          :class="{ active: activeTab === 'invites' }"
          @click="activeTab = 'invites'"
        >
          邀请码（{{ invites.length }}）
        </button>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <div class="relative w-56">
          <Search
            :size="14"
            class="absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none"
            style="color: var(--text-tertiary)"
          />
          <input
            v-model="searchQuery"
            type="search"
            :placeholder="activeTab === 'users' ? '搜索用户名' : '搜索邀请码或备注'"
            class="kfr-input !h-8 !pl-8 !text-[12px]"
          />
        </div>

        <button type="button" class="kfr-btn kfr-btn-secondary kfr-btn-sm" :disabled="loading" @click="loadData">
          <RefreshCw :size="14" :class="{ 'animate-spin': loading }" />
          <span>刷新</span>
        </button>

        <button
          v-if="activeTab === 'users'"
          type="button"
          class="kfr-btn kfr-btn-primary kfr-btn-sm"
          @click="userModalOpen = true"
        >
          <Plus :size="14" />
          <span>新建用户</span>
        </button>

        <button
          v-else
          type="button"
          class="kfr-btn kfr-btn-primary kfr-btn-sm"
          @click="inviteModalOpen = true"
        >
          <Plus :size="14" />
          <span>生成邀请码</span>
        </button>
      </div>
    </div>

    <!-- 用户列表 -->
    <div v-if="activeTab === 'users'" class="kfr-panel overflow-hidden">
      <div class="overflow-x-auto">
        <table class="kfr-table">
          <thead>
            <tr>
              <th>用户名</th>
              <th>角色</th>
              <th>状态</th>
              <th>创建时间</th>
              <th class="text-right">操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="loading && users.length === 0">
              <td colspan="5" class="text-center py-10" style="color: var(--text-tertiary)">正在加载用户列表…</td>
            </tr>
            <tr v-else-if="filteredUsers.length === 0">
              <td colspan="5" class="text-center py-10" style="color: var(--text-tertiary)">暂无用户</td>
            </tr>
            <tr v-for="user in filteredUsers" :key="user.id">
              <td>
                <div class="font-medium" style="color: var(--text-primary)">{{ user.username }}</div>
                <div class="font-mono-kfr text-[11px]" style="color: var(--text-tertiary)">{{ user.id }}</div>
              </td>
              <td>
                <StatusPill
                  :tone="isUserAdmin(user) ? 'accent' : 'offline'"
                  :label="isUserAdmin(user) ? '管理员' : '普通用户'"
                />
              </td>
              <td>
                <StatusPill
                  :tone="isUserDisabled(user) ? 'danger' : 'online'"
                  :label="isUserDisabled(user) ? '已停用' : '正常'"
                />
              </td>
              <td class="tabular text-[12px]" style="color: var(--text-secondary)">
                {{ formatDateTime(user.created_at_unix ?? user.created_at) }}
              </td>
              <td class="text-right">
                <button
                  type="button"
                  class="kfr-btn kfr-btn-sm"
                  :class="isUserDisabled(user) ? 'kfr-btn-secondary' : 'kfr-btn-danger'"
                  @click="pendingToggleUser = user"
                >
                  <UserCheck v-if="isUserDisabled(user)" :size="13" />
                  <UserX v-else :size="13" />
                  <span>{{ isUserDisabled(user) ? '启用' : '停用' }}</span>
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <!-- 邀请码列表 -->
    <div v-else class="kfr-panel overflow-hidden">
      <div class="overflow-x-auto">
        <table class="kfr-table">
          <thead>
            <tr>
              <th>邀请码</th>
              <th>使用次数</th>
              <th>状态</th>
              <th>过期时间</th>
              <th>备注</th>
              <th class="text-right">操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="loading && invites.length === 0">
              <td colspan="6" class="text-center py-10" style="color: var(--text-tertiary)">正在加载邀请码…</td>
            </tr>
            <tr v-else-if="filteredInvites.length === 0">
              <td colspan="6" class="text-center py-10" style="color: var(--text-tertiary)">暂无邀请码</td>
            </tr>
            <tr v-for="invite in filteredInvites" :key="invite.code">
              <td>
                <div class="inline-flex items-center gap-2">
                  <code
                    class="font-mono-kfr text-[12px] px-2 py-0.5 rounded-[6px]"
                    style="background: var(--bg-subtle); color: var(--text-primary)"
                  >
                    {{ invite.code }}
                  </code>
                  <button
                    type="button"
                    class="kfr-icon-btn !w-7 !h-7"
                    title="复制邀请码"
                    aria-label="复制邀请码"
                    @click="copy(invite.code, invite.code, `已复制邀请码 ${invite.code}`)"
                  >
                    <Check v-if="copiedKey === invite.code" :size="14" style="color: var(--success)" />
                    <Copy v-else :size="14" />
                  </button>
                </div>
              </td>
              <td class="tabular text-[12px]" style="color: var(--text-primary)">
                {{ invite.used_count }} / {{ invite.max_uses }}
              </td>
              <td>
                <StatusPill :tone="inviteStatus(invite).tone" :label="inviteStatus(invite).label" />
              </td>
              <td class="tabular text-[12px]" style="color: var(--text-secondary)">
                {{ formatDateTime(invite.expires_at_unix ?? invite.expires_at) }}
              </td>
              <td class="text-[12px]" style="color: var(--text-secondary)">
                {{ invite.note || '—' }}
              </td>
              <td class="text-right">
                <button
                  type="button"
                  class="kfr-btn kfr-btn-danger kfr-btn-sm"
                  @click="pendingDeleteInvite = invite"
                >
                  <Trash2 :size="13" />
                  <span>删除</span>
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <CreateUserModal :open="userModalOpen" @close="userModalOpen = false" @created="loadData" />
    <CreateInviteModal :open="inviteModalOpen" @close="inviteModalOpen = false" @created="loadData" />

    <!-- 停用/启用用户确认 -->
    <ConfirmModal
      :open="Boolean(pendingToggleUser)"
      :title="pendingToggleUser && isUserDisabled(pendingToggleUser) ? '启用用户' : '停用用户'"
      :message="
        pendingToggleUser
          ? isUserDisabled(pendingToggleUser)
            ? `确定要重新启用用户「${pendingToggleUser.username}」吗？`
            : `确定要停用用户「${pendingToggleUser.username}」吗？停用后该账号将无法登录。`
          : ''
      "
      :confirm-text="pendingToggleUser && isUserDisabled(pendingToggleUser) ? '确认启用' : '确认停用'"
      :danger="Boolean(pendingToggleUser && !isUserDisabled(pendingToggleUser))"
      :loading="actionLoading"
      @confirm="confirmToggleUser"
      @cancel="pendingToggleUser = null"
    />

    <!-- 删除邀请码确认 -->
    <ConfirmModal
      :open="Boolean(pendingDeleteInvite)"
      title="删除邀请码"
      :message="
        pendingDeleteInvite
          ? `确定要删除邀请码「${pendingDeleteInvite.code}」吗？删除后不可再用于新用户注册。`
          : ''
      "
      confirm-text="确认删除"
      danger
      :loading="actionLoading"
      @confirm="confirmDeleteInvite"
      @cancel="pendingDeleteInvite = null"
    />
  </div>
</template>
