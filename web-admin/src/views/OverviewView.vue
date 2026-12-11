<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import {
  Activity,
  ArrowDownUp,
  Check,
  Clock,
  Copy,
  KeyRound,
  Link2,
  Monitor,
  RefreshCw,
  Server,
  Users,
} from 'lucide-vue-next'
import StatusPill from '@/components/StatusPill.vue'
import { ApiError, api } from '@/api/client'
import type { AdminOverview } from '@/api/types'
import { useClipboard } from '@/composables/useClipboard'
import { useToast } from '@/composables/useToast'
import { formatBitsPerSec, formatUptime } from '@/utils/format'

const toast = useToast()
const { copiedKey, copy } = useClipboard()

const overview = ref<AdminOverview | null>(null)
const loading = ref(true)
const refreshing = ref(false)
const errorText = ref('')
const autoRefresh = ref(true)
let pollTimer: number | null = null

const onlinePercent = computed(() => {
  if (!overview.value || overview.value.total_devices <= 0) return 0
  return Math.min(100, Math.round((overview.value.online_devices / overview.value.total_devices) * 100))
})

async function fetchOverview(silent = false): Promise<void> {
  if (silent) {
    refreshing.value = true
  } else {
    loading.value = true
  }
  errorText.value = ''
  try {
    overview.value = await api.getOverview()
  } catch (err) {
    const msg = err instanceof ApiError ? err.message : '加载运行概览失败'
    errorText.value = msg
    if (!silent) {
      toast.error(msg)
    }
  } finally {
    loading.value = false
    refreshing.value = false
  }
}

function toggleAutoRefresh(): void {
  autoRefresh.value = !autoRefresh.value
  if (autoRefresh.value) {
    startPolling()
  } else {
    stopPolling()
  }
}

function startPolling(): void {
  stopPolling()
  pollTimer = window.setInterval(() => {
    if (autoRefresh.value && !document.hidden) {
      fetchOverview(true)
    }
  }, 10_000)
}

function stopPolling(): void {
  if (pollTimer !== null) {
    window.clearInterval(pollTimer)
    pollTimer = null
  }
}

onMounted(() => {
  fetchOverview(false)
  startPolling()
})

onBeforeUnmount(() => {
  stopPolling()
})
</script>

<template>
  <div class="flex flex-col gap-5">
    <!-- 顶部健康状态条 -->
    <div class="kfr-card px-4 py-3 flex flex-wrap items-center justify-between gap-3">
      <div class="flex flex-wrap items-center gap-3 text-[12px]">
        <StatusPill
          :tone="errorText ? 'danger' : 'online'"
          :label="errorText ? '连接异常' : '服务运行中'"
          :pulse="!errorText"
        />
        <span class="inline-flex items-center gap-1.5 tabular" style="color: var(--text-secondary)">
          <Server :size="14" style="color: var(--text-tertiary)" />
          <span>版本</span>
          <strong class="font-mono-kfr font-medium" style="color: var(--text-primary)">
            {{ overview?.server_version || '—' }}
          </strong>
        </span>
        <span class="hidden sm:inline" style="color: var(--border-strong)">|</span>
        <span class="inline-flex items-center gap-1.5 tabular" style="color: var(--text-secondary)">
          <Clock :size="14" style="color: var(--text-tertiary)" />
          <span>持续运行</span>
          <strong class="font-medium" style="color: var(--text-primary)">
            {{ overview ? formatUptime(overview.uptime_secs) : '—' }}
          </strong>
        </span>
      </div>

      <div class="flex items-center gap-2">
        <button
          type="button"
          class="kfr-btn kfr-btn-sm"
          :class="autoRefresh ? 'kfr-btn-secondary' : 'kfr-btn-ghost'"
          @click="toggleAutoRefresh"
        >
          <span>{{ autoRefresh ? '自动刷新：开' : '自动刷新：关' }}</span>
        </button>
        <button
          type="button"
          class="kfr-btn kfr-btn-secondary kfr-btn-sm"
          :disabled="refreshing || loading"
          @click="fetchOverview(true)"
        >
          <RefreshCw :size="14" :class="{ 'animate-spin': refreshing }" />
          <span>刷新</span>
        </button>
      </div>
    </div>

    <!-- 4 个核心 KPI 卡片 -->
    <div class="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-4">
      <!-- 在线设备 / 总设备数 -->
      <div class="kfr-card p-5 flex flex-col gap-3">
        <div class="flex items-center justify-between">
          <span class="text-[12px] font-medium" style="color: var(--text-secondary)">在线设备 / 总设备数</span>
          <span
            class="w-8 h-8 rounded-[8px] grid place-items-center"
            style="background: var(--success-bg); color: var(--success-text)"
          >
            <Monitor :size="16" />
          </span>
        </div>
        <div class="flex items-baseline gap-1.5 tabular">
          <span class="text-[28px] font-semibold leading-none tracking-tight" style="color: var(--text-primary)">
            {{ overview ? overview.online_devices : '—' }}
          </span>
          <span class="text-[14px]" style="color: var(--text-tertiary)">
            / {{ overview ? overview.total_devices : '—' }}
          </span>
        </div>
        <div class="flex items-center gap-2">
          <div class="flex-1 h-1.5 rounded-full overflow-hidden" style="background: var(--bg-subtle)">
            <div
              class="h-full rounded-full transition-[width] duration-300"
              :style="{ width: `${onlinePercent}%`, background: 'var(--success)' }"
            />
          </div>
          <span class="text-[11px] tabular" style="color: var(--text-tertiary)">{{ onlinePercent }}%</span>
        </div>
      </div>

      <!-- 活跃中继会话 -->
      <div class="kfr-card p-5 flex flex-col gap-3">
        <div class="flex items-center justify-between">
          <span class="text-[12px] font-medium" style="color: var(--text-secondary)">活跃中继会话</span>
          <span
            class="w-8 h-8 rounded-[8px] grid place-items-center"
            style="background: var(--bg-selected); color: var(--accent-text)"
          >
            <Activity :size="16" />
          </span>
        </div>
        <div class="text-[28px] font-semibold leading-none tracking-tight tabular" style="color: var(--text-primary)">
          {{ overview ? overview.active_relay_sessions : '—' }}
        </div>
        <div class="text-[12px]" style="color: var(--text-tertiary)">
          当前正在通过中继转发的实时连接
        </div>
      </div>

      <!-- 实时中继吞吐 TX/RX -->
      <div class="kfr-card p-5 flex flex-col gap-3">
        <div class="flex items-center justify-between">
          <span class="text-[12px] font-medium" style="color: var(--text-secondary)">实时中继吞吐</span>
          <span
            class="w-8 h-8 rounded-[8px] grid place-items-center"
            style="background: var(--warning-bg); color: var(--warning)"
          >
            <ArrowDownUp :size="16" />
          </span>
        </div>
        <div class="flex flex-col gap-1 tabular">
          <div class="flex items-baseline justify-between text-[13px]">
            <span style="color: var(--text-tertiary)">TX 上行</span>
            <span class="font-mono-kfr font-semibold text-[15px]" style="color: var(--text-primary)">
              {{ overview ? formatBitsPerSec(overview.relay_tx_bps) : '—' }}
            </span>
          </div>
          <div class="flex items-baseline justify-between text-[13px]">
            <span style="color: var(--text-tertiary)">RX 下行</span>
            <span class="font-mono-kfr font-semibold text-[15px]" style="color: var(--text-primary)">
              {{ overview ? formatBitsPerSec(overview.relay_rx_bps) : '—' }}
            </span>
          </div>
        </div>
      </div>

      <!-- 用户总数 -->
      <div class="kfr-card p-5 flex flex-col gap-3">
        <div class="flex items-center justify-between">
          <span class="text-[12px] font-medium" style="color: var(--text-secondary)">用户总数</span>
          <span
            class="w-8 h-8 rounded-[8px] grid place-items-center"
            style="background: var(--bg-subtle); color: var(--text-secondary)"
          >
            <Users :size="16" />
          </span>
        </div>
        <div class="text-[28px] font-semibold leading-none tracking-tight tabular" style="color: var(--text-primary)">
          {{ overview ? overview.total_users : '—' }}
        </div>
        <div class="text-[12px]" style="color: var(--text-tertiary)">
          已注册的团队与个人账号
        </div>
      </div>
    </div>

    <!-- 客户端一键接入卡片 -->
    <section class="kfr-panel p-5 lg:p-6">
      <div class="flex flex-wrap items-center justify-between gap-2 mb-4">
        <div>
          <h2 class="m-0 text-[15px] font-semibold" style="color: var(--text-primary)">客户端一键接入</h2>
          <p class="m-0 mt-1 text-[12px]" style="color: var(--text-secondary)">
            在 KenFutRemote 桌面端或移动端设置中填入引导地址，客户端将自动下发中继、信令与公钥配置
          </p>
        </div>
      </div>

      <div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
        <!-- Bootstrap URL -->
        <div
          class="rounded-[12px] border p-4 flex flex-col gap-2.5"
          style="background: var(--bg-subtle); border-color: var(--border-hairline)"
        >
          <div class="flex items-center justify-between gap-2">
            <span class="inline-flex items-center gap-1.5 text-[12px] font-medium" style="color: var(--text-secondary)">
              <Link2 :size="14" style="color: var(--accent-text)" />
              <span>引导地址（Bootstrap URL）</span>
            </span>
            <button
              type="button"
              class="kfr-btn kfr-btn-secondary kfr-btn-sm"
              :disabled="!overview?.bootstrap_url"
              @click="copy(overview?.bootstrap_url || '', 'bootstrap_url', '已复制引导地址')"
            >
              <Check v-if="copiedKey === 'bootstrap_url'" :size="14" style="color: var(--success)" />
              <Copy v-else :size="14" />
              <span>{{ copiedKey === 'bootstrap_url' ? '已复制' : '复制地址' }}</span>
            </button>
          </div>
          <div
            class="font-mono-kfr text-[12px] px-3 py-2.5 rounded-[8px] border break-all select-all"
            style="background: var(--bg-content); border-color: var(--border-hairline); color: var(--text-primary)"
          >
            {{ overview?.bootstrap_url || '—' }}
          </div>
        </div>

        <!-- Public Key -->
        <div
          class="rounded-[12px] border p-4 flex flex-col gap-2.5"
          style="background: var(--bg-subtle); border-color: var(--border-hairline)"
        >
          <div class="flex items-center justify-between gap-2">
            <span class="inline-flex items-center gap-1.5 text-[12px] font-medium" style="color: var(--text-secondary)">
              <KeyRound :size="14" style="color: var(--accent-text)" />
              <span>服务端公钥（Public Key）</span>
            </span>
            <button
              type="button"
              class="kfr-btn kfr-btn-secondary kfr-btn-sm"
              :disabled="!overview?.public_key"
              @click="copy(overview?.public_key || '', 'public_key', '已复制服务端公钥')"
            >
              <Check v-if="copiedKey === 'public_key'" :size="14" style="color: var(--success)" />
              <Copy v-else :size="14" />
              <span>{{ copiedKey === 'public_key' ? '已复制' : '复制公钥' }}</span>
            </button>
          </div>
          <div
            class="font-mono-kfr text-[12px] px-3 py-2.5 rounded-[8px] border break-all select-all"
            style="background: var(--bg-content); border-color: var(--border-hairline); color: var(--text-primary)"
          >
            {{ overview?.public_key || '—' }}
          </div>
        </div>
      </div>
    </section>
  </div>
</template>
