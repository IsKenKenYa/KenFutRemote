<!-- 设备与活跃中继会话管理 -->
<template>
  <div class="art-card min-w-0 p-5">
    <div class="flex flex-wrap items-center justify-between gap-3 mb-4">
      <ElTabs v-model="activeTab" class="!mb-0">
        <ElTabPane :label="`设备管理（${onlineCount}/${devices.length}）`" name="devices" />
        <ElTabPane :label="`活跃中继会话（${sessions.length}）`" name="sessions" />
      </ElTabs>

      <div class="flex flex-wrap items-center gap-2">
        <ElInput
          v-model="searchQuery"
          clearable
          :placeholder="activeTab === 'devices' ? '搜索设备名、ID、所属用户或 IP' : '搜索会话 ID 或对端 ID'"
          style="width: min(240px, 100%)"
        >
          <template #prefix>
            <ArtSvgIcon icon="ri:search-line" class="text-g-500" />
          </template>
        </ElInput>

        <ElRadioGroup v-if="activeTab === 'devices'" v-model="statusFilter" size="default">
          <ElRadioButton value="all">全部</ElRadioButton>
          <ElRadioButton value="online">在线</ElRadioButton>
          <ElRadioButton value="offline">离线</ElRadioButton>
        </ElRadioGroup>

        <ElRadioGroup v-else v-model="modeFilter" size="default">
          <ElRadioButton value="all">全部</ElRadioButton>
          <ElRadioButton value="tcp">TCP</ElRadioButton>
          <ElRadioButton value="udp">UDP</ElRadioButton>
          <ElRadioButton value="ws">WS</ElRadioButton>
        </ElRadioGroup>

        <ElButton :loading="loading" @click="loadData">
          <ArtSvgIcon icon="ri:refresh-line" class="mr-1" />
          刷新
        </ElButton>
      </div>
    </div>

    <!-- 设备列表 -->
    <ElTable v-if="activeTab === 'devices'" v-loading="loading" :data="pagedDevices" class="w-full" stripe>
      <ElTableColumn label="设备" min-width="230">
        <template #default="{ row }">
          <div class="flex items-center gap-3">
            <span class="size-8 rounded-lg flex-cc bg-g-200 text-g-700 shrink-0">
              <ArtSvgIcon :icon="osIcon(row.os || row.platform)" class="text-base" />
            </span>
            <div class="min-w-0">
              <div class="font-medium text-g-900 truncate">{{ deviceDisplayName(row) }}</div>
              <div class="font-mono-kfr text-xs text-g-500 truncate">{{ row.peer_id }}</div>
            </div>
          </div>
        </template>
      </ElTableColumn>

      <ElTableColumn label="状态" width="145">
        <template #default="{ row }">
          <span
            class="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs font-medium"
            :class="deviceStatusClass(row)"
          >
            <span
              class="w-1.5 h-1.5 rounded-full bg-current"
              :class="{ 'kfr-dot-breathe': isRendezvousOnline(row) }"
            />
            {{ deviceStatusLabel(row) }}
          </span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="所属用户" min-width="130">
        <template #default="{ row }">
          <span class="text-g-700">{{ deviceOwner(row) }}</span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="IP 地址" min-width="140">
        <template #default="{ row }">
          <span class="font-mono-kfr text-xs text-g-700">{{ deviceIp(row) }}</span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="最近活跃" min-width="150">
        <template #default="{ row }">
          <span class="tabular text-xs text-g-600" :title="formatDateTime(deviceLastSeen(row))">
            {{ formatRelativeTime(deviceLastSeen(row)) }}
          </span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="操作" width="110" align="right" fixed="right">
        <template #default="{ row }">
          <ElButton type="danger" link size="small" @click="handleRevokeDevice(row)">
            吊销移除
          </ElButton>
        </template>
      </ElTableColumn>
    </ElTable>

    <!-- 活跃中继会话列表 -->
    <ElTable v-else v-loading="loading" :data="pagedSessions" class="w-full" stripe>
      <ElTableColumn prop="id" label="会话 ID" min-width="180">
        <template #default="{ row }">
          <span class="font-mono-kfr text-xs text-g-900">{{ row.id }}</span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="模式" width="95">
        <template #default="{ row }">
          <span
            class="inline-flex items-center px-2 py-0.5 rounded text-xs font-mono-kfr font-medium uppercase"
            :class="sessionModeClass(row)"
          >
            {{ sessionMode(row) }}
          </span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="通信双方" min-width="240">
        <template #default="{ row }">
          <div class="inline-flex items-center gap-2 font-mono-kfr text-xs">
            <span class="text-g-900">{{ sessionPeerA(row) }}</span>
            <ArtSvgIcon icon="ri:arrow-right-line" class="text-g-500" />
            <span class="text-g-900">{{ sessionPeerB(row) }}</span>
          </div>
        </template>
      </ElTableColumn>

      <ElTableColumn label="转发流量" width="130">
        <template #default="{ row }">
          <span class="font-mono-kfr text-xs text-g-900">
            {{ formatBytes(sessionForwardedBytes(row)) }}
          </span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="限速策略" width="120">
        <template #default="{ row }">
          <span class="tabular text-xs text-g-700">{{ sessionRateLimit(row) }}</span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="运行时长" width="140">
        <template #default="{ row }">
          <span class="tabular text-xs text-g-600">
            {{
              row.duration_secs !== undefined
                ? formatUptime(row.duration_secs)
                : formatRelativeTime(row.created_at_unix ?? row.started_at)
            }}
          </span>
        </template>
      </ElTableColumn>

      <ElTableColumn label="操作" width="100" align="right" fixed="right">
        <template #default="{ row }">
          <ElButton type="danger" link size="small" @click="handleDisconnectSession(row)">
            断开连接
          </ElButton>
        </template>
      </ElTableColumn>
    </ElTable>
    <ElPagination
      v-if="activeTab === 'devices'"
      v-model:current-page="devicesPage"
      v-model:page-size="devicesPageSize"
      :page-sizes="tablePageSizes"
      :total="filteredDevices.length"
      :pager-count="5"
      layout="total, sizes, prev, pager, next"
      size="small"
      class="mt-4 flex-wrap"
    />
    <ElPagination
      v-else
      v-model:current-page="sessionsPage"
      v-model:page-size="sessionsPageSize"
      :page-sizes="tablePageSizes"
      :total="filteredSessions.length"
      :pager-count="5"
      layout="total, sizes, prev, pager, next"
      size="small"
      class="mt-4 flex-wrap"
    />
  </div>
</template>

<script setup lang="ts">
  import { ElMessage, ElMessageBox } from 'element-plus'
  import { ApiError, api as kfrApi } from '@/api/kfr-client'
  import type { AdminDevice, AdminRelaySession } from '@/api/kfr-types'
  import { tablePageSizes, useTablePagination } from '@/hooks/core/useTablePagination'
  import { formatBytes, formatDateTime, formatRelativeTime, formatUptime } from '@/utils/kfr-format'

  defineOptions({ name: 'KfrDevices' })

  const activeTab = ref<'devices' | 'sessions'>('devices')
  const devices = ref<AdminDevice[]>([])
  const sessions = ref<AdminRelaySession[]>([])
  const loading = ref(true)
  const searchQuery = ref('')
  const statusFilter = ref<'all' | 'online' | 'offline'>('all')
  const modeFilter = ref<'all' | 'tcp' | 'udp' | 'ws'>('all')

  function osIcon(os?: string): string {
    const val = (os || '').toLowerCase()
    if (val.includes('mac') || val.includes('darwin') || val.includes('osx')) return 'ri:apple-fill'
    if (val.includes('win')) return 'ri:windows-fill'
    if (val.includes('linux') || val.includes('ubuntu') || val.includes('debian')) return 'ri:ubuntu-fill'
    if (val.includes('android') || val.includes('ios') || val.includes('harmony')) return 'ri:smartphone-line'
    return 'ri:computer-line'
  }

  function deviceDisplayName(item: AdminDevice): string {
    return item.device_name || item.hostname || item.peer_id
  }

  function deviceOwner(item: AdminDevice): string {
    return item.owner || item.owner_username || item.owner_user_id || '未绑定'
  }

  function deviceIp(item: AdminDevice): string {
    return item.ip || item.remote_ip || '—'
  }

  function deviceLastSeen(item: AdminDevice): number | string | undefined {
    return item.last_seen_unix ?? item.last_seen_at
  }

  function isRendezvousOnline(item: AdminDevice): boolean {
    if (item.connection_state) return item.connection_state === 'rendezvous'
    if (typeof item.rendezvous_online === 'boolean') return item.rendezvous_online
    return item.online
  }

  function deviceStatusLabel(item: AdminDevice): string {
    if (item.connection_state === 'rendezvous' || item.rendezvous_online) {
      return item.transport ? `在线 · ${item.transport.toUpperCase()}` : '在线'
    }
    if (item.connection_state === 'heartbeat') {
      return '仅心跳'
    }
    return item.online ? '在线' : '离线'
  }

  function deviceStatusClass(item: AdminDevice): string {
    if (item.connection_state === 'rendezvous' || item.rendezvous_online) {
      return 'bg-success/10 text-success'
    }
    if (item.connection_state === 'heartbeat') {
      return 'bg-warning/15 text-warning'
    }
    return item.online ? 'bg-success/10 text-success' : 'bg-g-200 text-g-600'
  }

  function sessionMode(item: AdminRelaySession): string {
    return (item.mode || item.protocol || 'tcp').toLowerCase()
  }

  function sessionModeClass(item: AdminRelaySession): string {
    const mode = sessionMode(item)
    if (mode === 'udp') return 'bg-success/10 text-success'
    if (mode === 'ws') return 'bg-warning/15 text-warning'
    return 'bg-theme/10 text-theme'
  }

  function sessionPeerA(item: AdminRelaySession): string {
    return item.peer_a || item.source_peer_id || '—'
  }

  function sessionPeerB(item: AdminRelaySession): string {
    return item.peer_b || item.target_peer_id || '—'
  }

  function sessionForwardedBytes(item: AdminRelaySession): number {
    if (typeof item.forwarded_bytes === 'number') return item.forwarded_bytes
    return (item.tx_bytes || 0) + (item.rx_bytes || 0)
  }

  function sessionRateLimit(item: AdminRelaySession): string {
    const mbps = item.rate_limit_mbps ?? item.max_mbps
    if (mbps === undefined || mbps === null) return '默认策略'
    return mbps <= 0 ? '不限速' : `${mbps} Mbps`
  }

  const onlineCount = computed(() => devices.value.filter((d) => d.online).length)

  const filteredDevices = computed(() => {
    const q = searchQuery.value.trim().toLowerCase()
    return devices.value.filter((item) => {
      if (statusFilter.value === 'online' && !item.online) return false
      if (statusFilter.value === 'offline' && item.online) return false
      if (!q) return true
      return [
        item.peer_id,
        deviceDisplayName(item),
        deviceOwner(item),
        deviceIp(item),
        item.os || item.platform || ''
      ]
        .join(' ')
        .toLowerCase()
        .includes(q)
    })
  })

  const filteredSessions = computed(() => {
    const q = searchQuery.value.trim().toLowerCase()
    return sessions.value.filter((item) => {
      if (modeFilter.value !== 'all' && sessionMode(item) !== modeFilter.value) return false
      if (!q) return true
      return [item.id, sessionMode(item), sessionPeerA(item), sessionPeerB(item)]
        .join(' ')
        .toLowerCase()
        .includes(q)
    })
  })

  const { currentPage: devicesPage, pageSize: devicesPageSize, pageRows: pagedDevices } =
    useTablePagination(filteredDevices)
  const { currentPage: sessionsPage, pageSize: sessionsPageSize, pageRows: pagedSessions } =
    useTablePagination(filteredSessions)
  watch([searchQuery, statusFilter], () => { devicesPage.value = 1 })
  watch([searchQuery, modeFilter], () => { sessionsPage.value = 1 })

  async function loadData(): Promise<void> {
    loading.value = true
    try {
      const [deviceList, sessionList] = await Promise.all([kfrApi.getDevices(), kfrApi.getSessions()])
      devices.value = deviceList
      sessions.value = sessionList
    } catch (err) {
      ElMessage.error(err instanceof ApiError ? err.message : '加载设备与会话数据失败')
    } finally {
      loading.value = false
    }
  }

  async function handleRevokeDevice(item: AdminDevice): Promise<void> {
    try {
      await ElMessageBox.confirm(
        `确定要吊销并移除设备「${deviceDisplayName(item)}」（${item.peer_id}）吗？该设备的活跃中继连接将立即断开。`,
        '移除设备',
        { confirmButtonText: '确认移除', cancelButtonText: '取消', type: 'warning' }
      )
      await kfrApi.deleteDevice(item.peer_id)
      devices.value = devices.value.filter((d) => d.peer_id !== item.peer_id)
      ElMessage.success(`已移除设备 ${deviceDisplayName(item)}`)
    } catch (err) {
      if (err !== 'cancel' && err !== 'close') {
        ElMessage.error(err instanceof ApiError ? err.message : '移除设备失败')
      }
    }
  }

  async function handleDisconnectSession(item: AdminRelaySession): Promise<void> {
    try {
      await ElMessageBox.confirm(
        `确定要立即断开中继会话 ${item.id}（${sessionPeerA(item)} → ${sessionPeerB(item)}）吗？`,
        '断开中继会话',
        { confirmButtonText: '立即断开', cancelButtonText: '取消', type: 'warning' }
      )
      await kfrApi.deleteSession(item.id)
      sessions.value = sessions.value.filter((s) => s.id !== item.id)
      ElMessage.success(`已断开会话 ${item.id}`)
    } catch (err) {
      if (err !== 'cancel' && err !== 'close') {
        ElMessage.error(err instanceof ApiError ? err.message : '断开中继会话失败')
      }
    }
  }

  onMounted(() => {
    loadData()
  })
</script>
