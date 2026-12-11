<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { ArrowRight, RefreshCw, Search, Trash2, Unplug } from 'lucide-vue-next'
import ConfirmModal from '@/components/ConfirmModal.vue'
import OsIcon from '@/components/OsIcon.vue'
import StatusPill from '@/components/StatusPill.vue'
import { ApiError, api } from '@/api/client'
import type { AdminDevice, AdminRelaySession } from '@/api/types'
import { useToast } from '@/composables/useToast'
import { formatBytes, formatDateTime, formatRelativeTime, formatUptime } from '@/utils/format'

const toast = useToast()

const activeTab = ref<'devices' | 'sessions'>('devices')
const devices = ref<AdminDevice[]>([])
const sessions = ref<AdminRelaySession[]>([])
const loading = ref(true)
const searchQuery = ref('')
const statusFilter = ref<'all' | 'online' | 'offline'>('all')

const pendingRevokeDevice = ref<AdminDevice | null>(null)
const pendingDisconnectSession = ref<AdminRelaySession | null>(null)
const actionLoading = ref(false)

function deviceDisplayName(item: AdminDevice): string {
  return item.device_name || item.hostname || item.peer_id
}

function deviceOwner(item: AdminDevice): string {
  return item.owner || item.owner_username || item.owner_user_id || '未绑定'
}

function deviceIp(item: AdminDevice): string {
  return item.ip || item.last_ip || '—'
}

function deviceLastSeen(item: AdminDevice): number | string | undefined {
  return item.last_seen_unix ?? item.last_seen_at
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
      item.os || item.platform || '',
    ]
      .join(' ')
      .toLowerCase()
      .includes(q)
  })
})

const filteredSessions = computed(() => {
  const q = searchQuery.value.trim().toLowerCase()
  if (!q) return sessions.value
  return sessions.value.filter((item) =>
    [item.id, sessionPeerA(item), sessionPeerB(item)].join(' ').toLowerCase().includes(q),
  )
})

const onlineCount = computed(() => devices.value.filter((d) => d.online).length)

async function loadData(): Promise<void> {
  loading.value = true
  try {
    const [deviceList, sessionList] = await Promise.all([api.getDevices(), api.getSessions()])
    devices.value = deviceList
    sessions.value = sessionList
  } catch (err) {
    toast.error(err instanceof ApiError ? err.message : '加载设备与会话数据失败')
  } finally {
    loading.value = false
  }
}

async function confirmRevokeDevice(): Promise<void> {
  if (!pendingRevokeDevice.value) return
  actionLoading.value = true
  const target = pendingRevokeDevice.value
  try {
    await api.deleteDevice(target.peer_id)
    devices.value = devices.value.filter((item) => item.peer_id !== target.peer_id)
    toast.success(`已移除设备 ${deviceDisplayName(target)}`)
    pendingRevokeDevice.value = null
  } catch (err) {
    toast.error(err instanceof ApiError ? err.message : '移除设备失败')
  } finally {
    actionLoading.value = false
  }
}

async function confirmDisconnectSession(): Promise<void> {
  if (!pendingDisconnectSession.value) return
  actionLoading.value = true
  const target = pendingDisconnectSession.value
  try {
    await api.deleteSession(target.id)
    sessions.value = sessions.value.filter((item) => item.id !== target.id)
    toast.success(`已断开会话 ${target.id}`)
    pendingDisconnectSession.value = null
  } catch (err) {
    toast.error(err instanceof ApiError ? err.message : '断开中继会话失败')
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
    <!-- 顶部切换与过滤工具栏 -->
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div class="kfr-seg" role="tablist" aria-label="设备与会话切换">
        <button
          type="button"
          role="tab"
          :aria-selected="activeTab === 'devices'"
          :class="{ active: activeTab === 'devices' }"
          @click="activeTab = 'devices'"
        >
          设备列表（{{ onlineCount }}/{{ devices.length }}）
        </button>
        <button
          type="button"
          role="tab"
          :aria-selected="activeTab === 'sessions'"
          :class="{ active: activeTab === 'sessions' }"
          @click="activeTab = 'sessions'"
        >
          活跃中继会话（{{ sessions.length }}）
        </button>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <div class="relative w-60">
          <Search
            :size="14"
            class="absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none"
            style="color: var(--text-tertiary)"
          />
          <input
            v-model="searchQuery"
            type="search"
            :placeholder="activeTab === 'devices' ? '搜索设备名、ID、用户或 IP' : '搜索会话 ID 或对端 ID'"
            class="kfr-input !h-8 !pl-8 !text-[12px]"
          />
        </div>

        <div v-if="activeTab === 'devices'" class="kfr-seg">
          <button type="button" :class="{ active: statusFilter === 'all' }" @click="statusFilter = 'all'">
            全部
          </button>
          <button type="button" :class="{ active: statusFilter === 'online' }" @click="statusFilter = 'online'">
            在线
          </button>
          <button type="button" :class="{ active: statusFilter === 'offline' }" @click="statusFilter = 'offline'">
            离线
          </button>
        </div>

        <button type="button" class="kfr-btn kfr-btn-secondary kfr-btn-sm" :disabled="loading" @click="loadData">
          <RefreshCw :size="14" :class="{ 'animate-spin': loading }" />
          <span>刷新</span>
        </button>
      </div>
    </div>

    <!-- 设备表格 -->
    <div v-if="activeTab === 'devices'" class="kfr-panel overflow-hidden">
      <div class="overflow-x-auto">
        <table class="kfr-table">
          <thead>
            <tr>
              <th>设备</th>
              <th>状态</th>
              <th>所属用户</th>
              <th>IP 地址</th>
              <th>最近活跃</th>
              <th class="text-right">操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="loading && devices.length === 0">
              <td colspan="6" class="text-center py-10" style="color: var(--text-tertiary)">正在加载设备列表…</td>
            </tr>
            <tr v-else-if="filteredDevices.length === 0">
              <td colspan="6" class="text-center py-10" style="color: var(--text-tertiary)">暂无匹配设备</td>
            </tr>
            <tr v-for="item in filteredDevices" :key="item.peer_id">
              <td>
                <div class="flex items-center gap-2.5 min-w-[200px]">
                  <OsIcon :os="item.os || item.platform" />
                  <div class="min-w-0">
                    <div class="font-medium truncate" style="color: var(--text-primary)">
                      {{ deviceDisplayName(item) }}
                    </div>
                    <div class="font-mono-kfr text-[11px]" style="color: var(--text-tertiary)">
                      {{ item.peer_id }}
                    </div>
                  </div>
                </div>
              </td>
              <td>
                <StatusPill
                  :tone="item.online ? 'online' : 'offline'"
                  :label="item.online ? '在线' : '离线'"
                  :pulse="item.online"
                />
              </td>
              <td style="color: var(--text-secondary)">{{ deviceOwner(item) }}</td>
              <td class="font-mono-kfr text-[12px]" style="color: var(--text-secondary)">{{ deviceIp(item) }}</td>
              <td
                class="tabular text-[12px]"
                style="color: var(--text-secondary)"
                :title="formatDateTime(deviceLastSeen(item))"
              >
                {{ formatRelativeTime(deviceLastSeen(item)) }}
              </td>
              <td class="text-right">
                <button
                  type="button"
                  class="kfr-btn kfr-btn-danger kfr-btn-sm"
                  @click="pendingRevokeDevice = item"
                >
                  <Trash2 :size="13" />
                  <span>移除</span>
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <!-- 活跃中继会话表格 -->
    <div v-else class="kfr-panel overflow-hidden">
      <div class="overflow-x-auto">
        <table class="kfr-table">
          <thead>
            <tr>
              <th>会话 ID</th>
              <th>通信双方</th>
              <th>转发流量</th>
              <th>限速策略</th>
              <th>运行时长</th>
              <th class="text-right">操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="loading && sessions.length === 0">
              <td colspan="6" class="text-center py-10" style="color: var(--text-tertiary)">正在加载中继会话…</td>
            </tr>
            <tr v-else-if="filteredSessions.length === 0">
              <td colspan="6" class="text-center py-10" style="color: var(--text-tertiary)">当前没有活跃中继会话</td>
            </tr>
            <tr v-for="item in filteredSessions" :key="item.id">
              <td class="font-mono-kfr text-[12px]" style="color: var(--text-primary)">{{ item.id }}</td>
              <td>
                <div class="inline-flex items-center gap-2 font-mono-kfr text-[12px]">
                  <span style="color: var(--text-primary)">{{ sessionPeerA(item) }}</span>
                  <ArrowRight :size="13" style="color: var(--text-tertiary)" />
                  <span style="color: var(--text-primary)">{{ sessionPeerB(item) }}</span>
                </div>
              </td>
              <td class="font-mono-kfr text-[12px]" style="color: var(--text-primary)">
                {{ formatBytes(sessionForwardedBytes(item)) }}
              </td>
              <td class="tabular text-[12px]" style="color: var(--text-secondary)">
                {{ sessionRateLimit(item) }}
              </td>
              <td class="tabular text-[12px]" style="color: var(--text-secondary)">
                {{
                  item.duration_secs !== undefined
                    ? formatUptime(item.duration_secs)
                    : formatRelativeTime(item.created_at_unix ?? item.started_at)
                }}
              </td>
              <td class="text-right">
                <button
                  type="button"
                  class="kfr-btn kfr-btn-danger kfr-btn-sm"
                  @click="pendingDisconnectSession = item"
                >
                  <Unplug :size="13" />
                  <span>断开</span>
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <!-- 移除设备确认 -->
    <ConfirmModal
      :open="Boolean(pendingRevokeDevice)"
      title="移除设备"
      :message="
        pendingRevokeDevice
          ? `确定要吊销并移除设备「${deviceDisplayName(pendingRevokeDevice)}」（${pendingRevokeDevice.peer_id}）吗？该设备的活跃中继连接将立即断开。`
          : ''
      "
      confirm-text="确认移除"
      danger
      :loading="actionLoading"
      @confirm="confirmRevokeDevice"
      @cancel="pendingRevokeDevice = null"
    />

    <!-- 断开中继会话确认 -->
    <ConfirmModal
      :open="Boolean(pendingDisconnectSession)"
      title="断开中继会话"
      :message="
        pendingDisconnectSession
          ? `确定要立即断开中继会话 ${pendingDisconnectSession.id}（${sessionPeerA(pendingDisconnectSession)} → ${sessionPeerB(pendingDisconnectSession)}）吗？`
          : ''
      "
      confirm-text="立即断开"
      danger
      :loading="actionLoading"
      @confirm="confirmDisconnectSession"
      @cancel="pendingDisconnectSession = null"
    />
  </div>
</template>
