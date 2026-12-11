import { ref } from 'vue'
import { useToast } from './useToast'

export function useClipboard() {
  const copiedKey = ref<string | null>(null)
  const toast = useToast()
  let timer: number | null = null

  async function copy(text: string, key: string, label = '已复制到剪贴板'): Promise<boolean> {
    if (!text) {
      toast.error('暂无可复制内容')
      return false
    }
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text)
      } else {
        const textarea = document.createElement('textarea')
        textarea.value = text
        textarea.style.position = 'fixed'
        textarea.style.opacity = '0'
        document.body.appendChild(textarea)
        textarea.select()
        document.execCommand('copy')
        document.body.removeChild(textarea)
      }
      copiedKey.value = key
      toast.success(label)
      if (timer !== null) {
        window.clearTimeout(timer)
      }
      timer = window.setTimeout(() => {
        if (copiedKey.value === key) {
          copiedKey.value = null
        }
      }, 1800)
      return true
    } catch {
      toast.error('复制失败，请手动选中复制')
      return false
    }
  }

  return {
    copiedKey,
    copy,
  }
}
