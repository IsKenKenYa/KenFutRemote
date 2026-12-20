<!-- 总览仪表盘 -->
<template>
  <div class="flex flex-col gap-5 pb-4">
    <!-- 服务健康状态条 -->
    <div class="art-card px-5 py-3.5 flex flex-wrap items-center justify-between gap-3">
      <div class="flex flex-wrap items-center gap-4 text-xs">
        <span
          class="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full font-medium"
          :class="
            errorText
              ? 'bg-danger/10 text-danger'
              : 'bg-success/10 text-success'
          "
        >
          <span
            class="w-1.5 h-1.5 rounded-full bg-current"
            :class="{ 'kfr-dot-breathe': !errorText }"
          />
          <span>{{ errorText ? '连接异常' : '服务运行中' }}</span>
        </span>

        <span class="inline-flex items-center gap-1.5 text-g-600 tabular">
          <ArtSvgIcon icon="ri:server-line" class="text-sm text-g-500" />
          <span>版本</span>
          <strong class="font-mono-kfr text-g-900">{{ overview?.server_version || '—' }}</strong>
        </span>

        <span class="hidden sm:inline text-g-300">|</span>

        <span class="inline-flex items-center gap-1.5 text-g-600 tabular">
          <ArtSvgIcon icon="ri:time-line" class="text-sm text-g-500" />
          <span>持续运行</span>
          <strong class="text-g-900">
            {{ overview ? formatUptime(overview.uptime_secs) : '—' }}
          </strong>
        </span>
      </div>

      <div class="flex items-center gap-2">
        <ElButton size="small" :type="autoRefresh ? 'primary' : 'default'" plain @click="toggleAutoRefresh">
          {{ autoRefresh ? '自动刷新：开' : '自动刷新：关' }}
        </ElButton>
        <ElButton size="small" :loading="refreshing" @click="fetchOverview(true)">
          <ArtSvgIcon icon="ri:refresh-line" class="mr-1" />
          刷新
        </ElButton>
      </div>
    </div>

    <!-- 4 个核心 KPI 卡片 -->
    <div class="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-4">
      <!-- 在线设备 / 总设备数 -->
      <div class="art-card relative flex flex-col justify-between p-5 min-h-[140px]">
        <div class="flex items-start justify-between gap-3">
          <div>
            <span class="text-g-600 text-sm">在线设备 / 总设备数</span>
            <div class="mt-2.5 flex items-baseline gap-1.5 tabular">
              <span class="text-[28px] font-semibold leading-none text-g-900">
                {{ overview ? overview.online_devices : '—' }}
              </span>
              <span class="text-sm text-g-500">/ {{ overview ? overview.total_devices : '—' }}</span>
            </div>
          </div>
          <div class="size-12 rounded-xl flex-cc bg-success/10 shrink-0">
            <ArtSvgIcon icon="ri:computer-line" class="text-xl text-success" />
          </div>
        </div>

        <div class="mt-4 flex items-center gap-2.5">
          <ElProgress
            :percentage="onlinePercent"
            :stroke-width="6"
            :show-text="false"
            status="success"
            class="flex-1"
          />
          <span class="text-xs text-g-600 tabular">在线率 {{ onlinePercent }}%</span>
        </div>
      </div>

      <!-- 活跃中继会话 -->
      <div class="art-card relative flex flex-col justify-between p-5 min-h-[140px]">
        <div class="flex items-start justify-between gap-3">
          <div>
            <span class="text-g-600 text-sm">活跃中继会话</span>
            <div class="mt-2.5 text-[28px] font-semibold leading-none text-g-900 tabular">
              {{ overview ? overview.active_relay_sessions : '—' }}
            </div>
          </div>
          <div class="size-12 rounded-xl flex-cc bg-theme/10 shrink-0">
            <ArtSvgIcon icon="ri:pulse-line" class="text-xl text-theme" />
          </div>
        </div>
        <span class="mt-4 text-xs text-g-500">
          TCP {{ overview?.active_tcp_relay_sessions ?? 0 }} · UDP {{ overview?.active_udp_relay_sessions ?? 0 }} · WS {{ overview?.active_ws_relay_sessions ?? 0 }}
        </span>
      </div>

      <!-- 实时中继吞吐 TX/RX -->
      <div class="art-card relative flex flex-col justify-between p-5 min-h-[140px]">
        <div class="flex items-start justify-between gap-3">
          <div class="flex-1 min-w-0">
            <span class="text-g-600 text-sm">实时中继吞吐</span>
            <div class="mt-2.5 flex flex-col gap-1 tabular">
              <div class="flex items-baseline gap-2 text-xs">
                <span class="text-g-500 w-6">TX</span>
                <span class="font-mono-kfr text-[15px] font-semibold text-g-900">
                  {{ overview ? formatBitsPerSec(overview.relay_tx_bps) : '—' }}
                </span>
              </div>
              <div class="flex items-baseline gap-2 text-xs">
                <span class="text-g-500 w-6">RX</span>
                <span class="font-mono-kfr text-[15px] font-semibold text-g-900">
                  {{ overview ? formatBitsPerSec(overview.relay_rx_bps) : '—' }}
                </span>
              </div>
            </div>
          </div>
          <div class="size-12 rounded-xl flex-cc bg-warning/10 shrink-0">
            <ArtSvgIcon icon="ri:arrow-up-down-line" class="text-xl text-warning" />
          </div>
        </div>
        <span class="mt-3 text-xs text-g-500">实时上下行中继带宽统计</span>
      </div>

      <!-- 用户总数 -->
      <div class="art-card relative flex flex-col justify-between p-5 min-h-[140px]">
        <div class="flex items-start justify-between gap-3">
          <div>
            <span class="text-g-600 text-sm">用户总数</span>
            <div class="mt-2.5 text-[28px] font-semibold leading-none text-g-900 tabular">
              {{ overview ? overview.total_users : '—' }}
            </div>
          </div>
          <div class="size-12 rounded-xl flex-cc bg-theme/10 shrink-0">
            <ArtSvgIcon icon="ri:group-line" class="text-xl text-theme" />
          </div>
        </div>
        <span class="mt-4 text-xs text-g-500">已注册的团队与个人账号</span>
      </div>
    </div>

    <!-- 客户端一键接入卡片 -->
    <div class="art-card p-6">
      <div class="mb-5">
        <h3 class="text-base font-semibold text-g-900 m-0">客户端一键接入</h3>
      </div>

      <div v-if="overview?.access_code" class="mb-4 rounded-xl border border-theme/30 bg-theme/5 p-4">
        <div class="flex items-center justify-between gap-2 mb-3">
          <label for="kfr-access-code" class="text-sm font-semibold text-g-900">单行接入码</label>
          <ElButton
            type="primary"
            size="small"
            @click="copyText(overview.access_code, 'access_code', '已复制接入码')"
          >
            {{ copiedKey === 'access_code' ? '已复制' : '复制接入码' }}
          </ElButton>
        </div>
        <input
          id="kfr-access-code"
          :value="overview.access_code"
          readonly
          class="w-full min-w-0 font-mono-kfr text-xs px-3.5 py-2.5 rounded-lg border border-full-d bg-box text-g-900"
        />
      </div>

      <div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
        <div class="rounded-xl border border-full-d p-4 bg-g-100/60 flex flex-col gap-3">
          <div class="flex items-center justify-between gap-2">
            <span class="inline-flex items-center gap-2 text-sm font-medium text-g-800">
              <ArtSvgIcon icon="ri:link-m" class="text-theme text-base" />
              <span>引导地址（Bootstrap URL）</span>
            </span>
            <ElButton
              size="small"
              :disabled="!overview?.bootstrap_url"
              @click="copyText(overview?.bootstrap_url || '', 'bootstrap_url', '已复制引导地址')"
            >
              <ArtSvgIcon
                :icon="copiedKey === 'bootstrap_url' ? 'ri:check-line' : 'ri:file-copy-line'"
                class="mr-1"
              />
              {{ copiedKey === 'bootstrap_url' ? '已复制' : '复制地址' }}
            </ElButton>
          </div>
          <div
            class="font-mono-kfr text-xs px-3.5 py-2.5 rounded-lg border border-full-d bg-box text-g-900 break-all select-all"
          >
            {{ overview?.bootstrap_url || '—' }}
          </div>
        </div>

        <div class="rounded-xl border border-full-d p-4 bg-g-100/60 flex flex-col gap-3">
          <div class="flex items-center justify-between gap-2">
            <span class="inline-flex items-center gap-2 text-sm font-medium text-g-800">
              <ArtSvgIcon icon="ri:key-2-line" class="text-theme text-base" />
              <span>服务端公钥（Public Key）</span>
            </span>
            <ElButton
              size="small"
              :disabled="!overview?.public_key"
              @click="copyText(overview?.public_key || '', 'public_key', '已复制服务端公钥')"
            >
              <ArtSvgIcon
                :icon="copiedKey === 'public_key' ? 'ri:check-line' : 'ri:file-copy-line'"
                class="mr-1"
              />
              {{ copiedKey === 'public_key' ? '已复制' : '复制公钥' }}
            </ElButton>
          </div>
          <div
            class="font-mono-kfr text-xs px-3.5 py-2.5 rounded-lg border border-full-d bg-box text-g-900 break-all select-all"
          >
            {{ overview?.public_key || '—' }}
          </div>
        </div>
      </div>

      <dl v-if="endpoints.some(({ value }) => value)" class="mt-4 grid grid-cols-1 lg:grid-cols-2 xl:grid-cols-4 gap-4">
        <template v-for="{ key, label, value } in endpoints" :key="key">
          <div v-if="value" class="min-w-0 rounded-xl border border-full-d p-4 bg-g-100/60">
            <dt class="flex items-center justify-between gap-2 text-sm font-medium text-g-800">
              {{ label }}
              <ElButton
                size="small"
                :aria-label="`复制${label}`"
                @click="copyText(value, key, `已复制${label}`)"
              >
                {{ copiedKey === key ? '已复制' : '复制' }}
              </ElButton>
            </dt>
            <dd class="m-0 mt-3 font-mono-kfr text-xs text-g-900 break-all select-all">
              {{ value }}
            </dd>
          </div>
        </template>
      </dl>
    </div>
  </div>
</template>

<script setup lang="ts">
  import { ElMessage } from 'element-plus'
  import { ApiError, api as kfrApi } from '@/api/kfr-client'
  import type { AdminOverview } from '@/api/kfr-types'
  import { copyText as copyToClipboard } from '@/utils/clipboard'
  import { formatBitsPerSec, formatUptime } from '@/utils/kfr-format'

  defineOptions({ name: 'Console' })

  const overview = ref<AdminOverview | null>(null)
  const loading = ref(true)
  const refreshing = ref(false)
  const errorText = ref('')
  const autoRefresh = ref(true)
  const copiedKey = ref<string | null>(null)
  let pollTimer: number | null = null

  const endpoints = computed(() => [
    { key: 'signal_ws_url', label: 'WebSocket 打洞', value: overview.value?.signal_ws_url },
    { key: 'derp_ws_url', label: 'WebSocket 中继', value: overview.value?.derp_ws_url },
    { key: 'udp_relay_addr', label: 'UDP 数据报中继', value: overview.value?.udp_relay_addr },
    { key: 'stun_addr', label: 'STUN', value: overview.value?.stun_addr }
  ])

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
      overview.value = await kfrApi.getOverview()
    } catch (err) {
      const msg = err instanceof ApiError ? err.message : '加载运行概览失败'
      errorText.value = msg
      if (!silent) {
        ElMessage.error(msg)
      }
    } finally {
      loading.value = false
      refreshing.value = false
    }
  }

  async function copyText(text: string, key: string, successMsg: string): Promise<void> {
    if (!text) return
    if (!(await copyToClipboard(text))) {
      ElMessage.error('复制失败，请手动选中复制')
      return
    }
    copiedKey.value = key
    ElMessage.success(successMsg)
    window.setTimeout(() => {
      if (copiedKey.value === key) copiedKey.value = null
    }, 1800)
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

  function toggleAutoRefresh(): void {
    autoRefresh.value = !autoRefresh.value
    if (autoRefresh.value) startPolling()
    else stopPolling()
  }

  onMounted(() => {
    fetchOverview(false)
    startPolling()
  })

  onBeforeUnmount(() => {
    stopPolling()
  })
</script>
