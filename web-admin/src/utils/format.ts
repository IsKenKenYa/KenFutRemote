export function formatBitsPerSec(bps: number | undefined | null): string {
  const value = Math.max(0, Number(bps) || 0)
  if (value < 1000) return `${Math.round(value)} bps`
  if (value < 1_000_000) return `${(value / 1000).toFixed(1)} Kbps`
  if (value < 1_000_000_000) return `${(value / 1_000_000).toFixed(2)} Mbps`
  return `${(value / 1_000_000_000).toFixed(2)} Gbps`
}

export function formatBytes(bytes: number | undefined | null): string {
  const value = Math.max(0, Number(bytes) || 0)
  if (value < 1024) return `${Math.round(value)} B`
  if (value < 1024 ** 2) return `${(value / 1024).toFixed(1)} KB`
  if (value < 1024 ** 3) return `${(value / 1024 ** 2).toFixed(1)} MB`
  return `${(value / 1024 ** 3).toFixed(2)} GB`
}

export function formatUptime(secs: number | undefined | null): string {
  const total = Math.max(0, Math.floor(Number(secs) || 0))
  const days = Math.floor(total / 86400)
  const hours = Math.floor((total % 86400) / 3600)
  const minutes = Math.floor((total % 3600) / 60)
  const seconds = total % 60

  if (days > 0) return `${days} 天 ${hours} 小时 ${minutes} 分`
  if (hours > 0) return `${hours} 小时 ${minutes} 分`
  if (minutes > 0) return `${minutes} 分 ${seconds} 秒`
  return `${seconds} 秒`
}

function toDate(input: number | string | undefined | null): Date | null {
  if (input === undefined || input === null || input === '') return null
  if (typeof input === 'number') {
    if (!Number.isFinite(input) || input <= 0) return null
    const ms = input < 1e12 ? input * 1000 : input
    return new Date(ms)
  }
  const numeric = Number(input)
  if (!Number.isNaN(numeric) && numeric > 0) {
    const ms = numeric < 1e12 ? numeric * 1000 : numeric
    return new Date(ms)
  }
  const date = new Date(input)
  return Number.isNaN(date.getTime()) ? null : date
}

export function formatDateTime(input: number | string | undefined | null): string {
  const date = toDate(input)
  if (!date) return '—'
  const y = date.getFullYear()
  const m = String(date.getMonth() + 1).padStart(2, '0')
  const d = String(date.getDate()).padStart(2, '0')
  const hh = String(date.getHours()).padStart(2, '0')
  const mm = String(date.getMinutes()).padStart(2, '0')
  const ss = String(date.getSeconds()).padStart(2, '0')
  return `${y}-${m}-${d} ${hh}:${mm}:${ss}`
}

export function formatRelativeTime(input: number | string | undefined | null): string {
  const date = toDate(input)
  if (!date) return '—'
  const diffSec = Math.floor((Date.now() - date.getTime()) / 1000)
  if (diffSec < 10) return '刚刚'
  if (diffSec < 60) return `${diffSec} 秒前`
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)} 分钟前`
  if (diffSec < 86400) return `${Math.floor(diffSec / 3600)} 小时前`
  if (diffSec < 86400 * 7) return `${Math.floor(diffSec / 86400)} 天前`
  return formatDateTime(date.getTime())
}
