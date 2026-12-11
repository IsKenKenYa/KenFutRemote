<!-- 用户与邀请码管理 -->
<template>
  <div class="art-card min-w-0 p-5">
    <div class="flex flex-wrap items-center justify-between gap-3 mb-4">
      <ElTabs v-model="activeTab" class="!mb-0">
        <ElTabPane :label="`用户管理（${users.length}）`" name="users" />
        <ElTabPane :label="`邀请码管理（${invites.length}）`" name="invites" />
      </ElTabs>

      <div class="flex flex-wrap items-center gap-2">
        <ElInput
          v-model="searchQuery"
          clearable
          :placeholder="activeTab === 'users' ? '搜索用户名' : '搜索邀请码或备注'"
          style="width: 220px"
        >
          <template #prefix>
            <ArtSvgIcon icon="ri:search-line" class="text-g-500" />
          </template>
        </ElInput>

        <ElButton :loading="loading" @click="loadData">
          <ArtSvgIcon icon="ri:refresh-line" class="mr-1" />
          刷新
        </ElButton>

        <ElButton v-if="activeTab === 'users'" type="primary" @click="openUserDialog">
          <ArtSvgIcon icon="ri:user-add-line" class="mr-1" />
          新建用户
        </ElButton>

        <ElButton v-else type="primary" @click="openInviteDialog">
          <ArtSvgIcon icon="ri:ticket-2-line" class="mr-1" />
          生成邀请码
        </ElButton>
      </div>
    </div>

    <!-- 用户列表 -->
    <ElTable v-if="activeTab === 'users'" v-loading="loading" :data="pagedUsers" class="w-full" stripe>
      <ElTableColumn label="用户" min-width="180">
        <template #default="{ row }">
          <div class="font-medium text-g-900">{{ row.username }}</div>
          <div class="font-mono-kfr text-xs text-g-500">{{ row.id }}</div>
        </template>
      </ElTableColumn>

      <ElTableColumn label="角色" width="120">
        <template #default="{ row }">
          <ElTag :type="isUserAdmin(row) ? 'primary' : 'info'" effect="light" round>
            {{ isUserAdmin(row) ? '管理员' : '普通用户' }}
          </ElTag>
        </template>
      </ElTableColumn>

      <ElTableColumn label="状态" width="110">
        <template #default="{ row }">
          <ElTag :type="isUserDisabled(row) ? 'danger' : 'success'" effect="light" round>
            {{ isUserDisabled(row) ? '已停用' : '正常' }}
          </ElTag>
        </template>
      </ElTableColumn>

      <ElTableColumn label="创建时间" min-width="170">
        <template #default="{ row }">
          <span class="tabular text-xs text-g-600">
            {{ formatDateTime(row.created_at_unix ?? row.created_at) }}
          </span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="操作" width="230" align="right">
        <template #default="{ row }">
          <ElButton type="primary" link size="small" @click="openUserEdit(row, 'password')">
            重置密码
          </ElButton>
          <ElButton type="primary" link size="small" @click="openUserEdit(row, 'role')">
            修改角色
          </ElButton>
          <ElButton
            :type="isUserDisabled(row) ? 'primary' : 'danger'"
            link
            size="small"
            @click="handleToggleUser(row)"
          >
            {{ isUserDisabled(row) ? '启用账号' : '停用账号' }}
          </ElButton>
        </template>
      </ElTableColumn>
    </ElTable>

    <!-- 邀请码列表 -->
    <ElTable v-else v-loading="loading" :data="filteredInvites" class="w-full" stripe>
      <ElTableColumn label="邀请码" min-width="220">
        <template #default="{ row }">
          <div class="inline-flex items-center gap-2">
            <code class="font-mono-kfr text-xs px-2 py-1 rounded bg-g-200 text-g-900">
              {{ row.code }}
            </code>
            <ElButton
              link
              size="small"
              type="primary"
              @click="copyInviteCode(row.code)"
            >
              <ArtSvgIcon
                :icon="copiedCode === row.code ? 'ri:check-line' : 'ri:file-copy-line'"
                class="mr-0.5"
              />
              {{ copiedCode === row.code ? '已复制' : '复制' }}
            </ElButton>
          </div>
        </template>
      </ElTableColumn>

      <ElTableColumn label="使用次数" width="120">
        <template #default="{ row }">
          <span class="tabular text-xs text-g-900">{{ row.used_count }} / {{ row.max_uses }}</span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="状态" width="100">
        <template #default="{ row }">
          <ElTag :type="inviteStatus(row).type" effect="light" round>
            {{ inviteStatus(row).label }}
          </ElTag>
        </template>
      </ElTableColumn>

      <ElTableColumn label="过期时间" min-width="170">
        <template #default="{ row }">
          <span class="tabular text-xs text-g-600">
            {{ formatDateTime(row.expires_at_unix ?? row.expires_at) }}
          </span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="备注" min-width="150">
        <template #default="{ row }">
          <span class="text-xs text-g-600">{{ row.note || '—' }}</span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="操作" width="90" align="right" fixed="right">
        <template #default="{ row }">
          <ElButton type="danger" link size="small" @click="handleDeleteInvite(row)">
            删除
          </ElButton>
        </template>
      </ElTableColumn>
    </ElTable>

    <ElPagination
      v-if="activeTab === 'users'"
      v-model:current-page="userPage"
      v-model:page-size="userPageSize"
      :page-sizes="tablePageSizes"
      :total="filteredUsers.length"
      :pager-count="5"
      layout="total, sizes, prev, pager, next"
      size="small"
      class="mt-4 flex-wrap"
    />

    <!-- 新建用户弹窗 -->
    <ElDialog v-model="userDialogOpen" title="新建用户" width="min(480px, 92vw)" destroy-on-close>
      <ElForm :model="userForm" label-position="top">
        <ElFormItem label="用户名" required>
          <ElInput v-model.trim="userForm.username" placeholder="例如 alice" />
        </ElFormItem>
        <ElFormItem label="初始密码" required>
          <ElInput v-model="userForm.password" type="password" show-password placeholder="至少 8 位密码" />
        </ElFormItem>
        <ElFormItem>
          <ElCheckbox v-model="userForm.is_admin">授予管理员权限</ElCheckbox>
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="userDialogOpen = false">取消</ElButton>
        <ElButton type="primary" :loading="submitting" @click="handleCreateUser">创建用户</ElButton>
      </template>
    </ElDialog>

    <ElDialog
      v-model="editDialogOpen"
      :title="editMode === 'password' ? '重置密码' : '修改角色'"
      width="min(480px, 92vw)"
      destroy-on-close
      :close-on-click-modal="!submitting"
      :close-on-press-escape="!submitting"
      :show-close="!submitting"
      @closed="editPassword = ''"
    >
      <p class="mb-3 break-all">{{ editingUser?.username }}</p>
      <ElForm label-position="top" @submit.prevent="handleEditUser">
        <ElFormItem v-if="editMode === 'password'" label="新密码" required>
          <ElInput v-model="editPassword" type="password" show-password autocomplete="new-password" />
          <span class="text-xs text-g-600">密码须为 8 至 1024 字节。重置后该账号需重新登录。</span>
        </ElFormItem>
        <ElFormItem v-else label="角色" required>
          <ElSelect v-model="editRole">
            <ElOption label="管理员" value="admin" />
            <ElOption label="普通用户" value="member" />
          </ElSelect>
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton :disabled="submitting" @click="editDialogOpen = false">取消</ElButton>
        <ElButton type="primary" :loading="submitting" @click="handleEditUser">保存</ElButton>
      </template>
    </ElDialog>

    <!-- 生成邀请码弹窗 -->
    <ElDialog v-model="inviteDialogOpen" title="生成邀请码" width="min(480px, 92vw)" destroy-on-close>
      <ElForm :model="inviteForm" label-position="top">
        <ElFormItem label="最大可用次数（1 为一次性邀请码）" required>
          <div class="flex flex-wrap items-center gap-2 w-full">
            <ElInputNumber v-model="inviteForm.max_uses" :min="1" :max="1000" />
            <ElButton size="small" @click="inviteForm.max_uses = 1">一次性</ElButton>
            <ElButton size="small" @click="inviteForm.max_uses = 5">5 次</ElButton>
          </div>
        </ElFormItem>
        <ElFormItem label="有效期（小时）" required>
          <div class="flex flex-wrap items-center gap-2 w-full">
            <ElInputNumber v-model="inviteForm.ttl_hours" :min="1" :max="8760" />
            <ElButton size="small" @click="inviteForm.ttl_hours = 24">24h</ElButton>
            <ElButton size="small" @click="inviteForm.ttl_hours = 168">7 天</ElButton>
          </div>
        </ElFormItem>
        <ElFormItem label="备注（可选）">
          <ElInput v-model.trim="inviteForm.note" placeholder="例如：研发团队成员" />
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="inviteDialogOpen = false">取消</ElButton>
        <ElButton type="primary" :loading="submitting" @click="handleCreateInvite">生成并复制</ElButton>
      </template>
    </ElDialog>
  </div>
</template>

<script setup lang="ts">
  import { ElMessage, ElMessageBox } from 'element-plus'
  import { ApiError, api as kfrApi, getStoredUser } from '@/api/kfr-client'
  import type { AdminInvite, AdminUser } from '@/api/kfr-types'
  import { tablePageSizes, useTablePagination } from '@/hooks/core/useTablePagination'
  import { useUserStore } from '@/store/modules/user'
  import { copyText } from '@/utils/clipboard'
  import { formatDateTime } from '@/utils/kfr-format'

  defineOptions({ name: 'KfrUsers' })

  const activeTab = ref<'users' | 'invites'>('users')
  const users = ref<AdminUser[]>([])
  const invites = ref<AdminInvite[]>([])
  const loading = ref(true)
  const submitting = ref(false)
  const searchQuery = ref('')
  const copiedCode = ref<string | null>(null)

  const userDialogOpen = ref(false)
  const userForm = reactive({ username: '', password: '', is_admin: false })

  const editDialogOpen = ref(false)
  const editingUser = ref<AdminUser | null>(null)
  const editMode = ref<'password' | 'role'>('password')
  const editPassword = ref('')
  const editRole = ref<'admin' | 'member'>('member')

  const inviteDialogOpen = ref(false)
  const inviteForm = reactive({ max_uses: 1, ttl_hours: 72, note: '' })

  function isUserDisabled(user: AdminUser): boolean {
    if (typeof user.disabled === 'boolean') return user.disabled
    if (typeof user.enabled === 'boolean') return !user.enabled
    return user.status === 'disabled'
  }

  function isUserAdmin(user: AdminUser): boolean {
    return Boolean(user.is_admin) || user.role === 'admin'
  }

  function inviteStatus(invite: AdminInvite): { type: 'success' | 'warning' | 'info'; label: string } {
    if (invite.revoked) return { type: 'info', label: '已撤销' }
    if (invite.max_uses > 0 && invite.used_count >= invite.max_uses) {
      return { type: 'info', label: '已用完' }
    }
    const exp = invite.expires_at_unix ?? invite.expires_at
    if (exp) {
      const ms = typeof exp === 'number' ? (exp < 1e12 ? exp * 1000 : exp) : Date.parse(String(exp))
      if (!Number.isNaN(ms) && ms > 0 && ms < Date.now()) {
        return { type: 'warning', label: '已过期' }
      }
    }
    return { type: 'success', label: '可用' }
  }

  const filteredUsers = computed(() => {
    const q = searchQuery.value.trim().toLowerCase()
    if (!q) return users.value
    return users.value.filter((item) => [item.username, item.id, item.role || ''].join(' ').toLowerCase().includes(q))
  })
  const { currentPage: userPage, pageSize: userPageSize, pageRows: pagedUsers } =
    useTablePagination(filteredUsers)
  watch(searchQuery, () => { userPage.value = 1 })

  const filteredInvites = computed(() => {
    const q = searchQuery.value.trim().toLowerCase()
    if (!q) return invites.value
    return invites.value.filter((item) => [item.code, item.note || ''].join(' ').toLowerCase().includes(q))
  })

  async function loadData(): Promise<void> {
    loading.value = true
    try {
      const [userList, inviteList] = await Promise.all([kfrApi.getUsers(), kfrApi.getInvites()])
      users.value = userList
      invites.value = inviteList
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '加载用户与邀请码失败')
    } finally {
      loading.value = false
    }
  }

  function openUserDialog(): void {
    userForm.username = ''
    userForm.password = ''
    userForm.is_admin = false
    userDialogOpen.value = true
  }

  function openInviteDialog(): void {
    inviteForm.max_uses = 1
    inviteForm.ttl_hours = 72
    inviteForm.note = ''
    inviteDialogOpen.value = true
  }

  async function handleCreateUser(): Promise<void> {
    if (!userForm.username || !userForm.password) {
      ElMessage.warning('请填写用户名和初始密码')
      return
    }
    submitting.value = true
    try {
      await kfrApi.createUser({
        username: userForm.username,
        password: userForm.password,
        is_admin: userForm.is_admin,
        role: userForm.is_admin ? 'admin' : 'member'
      })
      ElMessage.success(`已创建用户 ${userForm.username}`)
      userDialogOpen.value = false
      await loadData()
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '创建用户失败')
    } finally {
      submitting.value = false
    }
  }

  async function handleToggleUser(user: AdminUser): Promise<void> {
    const nextDisabled = !isUserDisabled(user)
    try {
      await ElMessageBox.confirm(
        nextDisabled
          ? `确定要停用用户「${user.username}」吗？停用后该账号将无法登录。`
          : `确定要重新启用用户「${user.username}」吗？`,
        nextDisabled ? '停用用户' : '启用用户',
        {
          confirmButtonText: nextDisabled ? '确认停用' : '确认启用',
          cancelButtonText: '取消',
          type: nextDisabled ? 'warning' : 'info'
        }
      )
      await kfrApi.patchUser(user.id, { disabled: nextDisabled, enabled: !nextDisabled })
      ElMessage.success(nextDisabled ? `已停用用户 ${user.username}` : `已启用用户 ${user.username}`)
      await loadData()
    } catch (err) {
      if (err !== 'cancel' && err !== 'close') {
        ElMessage.error(err instanceof ApiError ? err.message : '更新用户状态失败')
      }
    }
  }

  function openUserEdit(user: AdminUser, mode: 'password' | 'role'): void {
    editingUser.value = user
    editMode.value = mode
    editPassword.value = ''
    editRole.value = isUserAdmin(user) ? 'admin' : 'member'
    editDialogOpen.value = true
  }

  async function handleEditUser(): Promise<void> {
    const user = editingUser.value
    if (!user || submitting.value) return
    const resetPassword = editMode.value === 'password'
    if (resetPassword) {
      const size = new TextEncoder().encode(editPassword.value).length
      if (size < 8 || size > 1024) {
        ElMessage.warning('密码长度须为 8 至 1024 字节')
        return
      }
    }

    submitting.value = true
    try {
      const updated = resetPassword
        ? await kfrApi.resetUserPassword(user.id, editPassword.value)
        : await kfrApi.updateUserRole(user.id, editRole.value)
      users.value = users.value.map((item) => item.id === updated.id ? updated : item)
      editDialogOpen.value = false
      ElMessage.success(resetPassword ? '已重置密码' : '已修改角色')
      if (updated.username === getStoredUser().username && (resetPassword || !isUserAdmin(updated))) {
        useUserStore().logOut()
      }
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '更新用户失败')
    } finally {
      submitting.value = false
    }
  }

  async function copyInviteCode(code: string): Promise<void> {
    if (!(await copyText(code))) {
      ElMessage.error('复制失败，请手动复制')
      return
    }
    copiedCode.value = code
    ElMessage.success('已复制邀请码')
    window.setTimeout(() => {
      if (copiedCode.value === code) copiedCode.value = null
    }, 1800)
  }

  async function handleCreateInvite(): Promise<void> {
    submitting.value = true
    try {
      const created = await kfrApi.createInvite({
        max_uses: inviteForm.max_uses,
        ttl_hours: inviteForm.ttl_hours,
        note: inviteForm.note || undefined
      })
      inviteDialogOpen.value = false
      await loadData()
      if (created?.code) {
        await copyInviteCode(created.code)
      } else {
        ElMessage.success('邀请码已生成')
      }
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '生成邀请码失败')
    } finally {
      submitting.value = false
    }
  }

  async function handleDeleteInvite(invite: AdminInvite): Promise<void> {
    try {
      await ElMessageBox.confirm(
        `确定要删除邀请码「${invite.code}」吗？删除后不可再用于新用户注册。`,
        '删除邀请码',
        { confirmButtonText: '确认删除', cancelButtonText: '取消', type: 'warning' }
      )
      await kfrApi.deleteInvite(invite.code)
      invites.value = invites.value.filter((i) => i.code !== invite.code)
      ElMessage.success(`已删除邀请码 ${invite.code}`)
    } catch (err) {
      if (err !== 'cancel' && err !== 'close') {
        ElMessage.error(err instanceof ApiError ? err.message : '删除邀请码失败')
      }
    }
  }

  onMounted(() => {
    loadData()
  })
</script>
