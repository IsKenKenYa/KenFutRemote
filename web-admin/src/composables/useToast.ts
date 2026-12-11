import { ref } from 'vue'

export type ToastKind = 'success' | 'error' | 'info'

export interface ToastItem {
  id: number
  kind: ToastKind
  message: string
}

const toasts = ref<ToastItem[]>([])
let nextId = 1

export function useToast() {
  function push(message: string, kind: ToastKind = 'info', durationMs = 2800): void {
    const id = nextId++
    toasts.value.push({ id, kind, message })
    window.setTimeout(() => {
      dismiss(id)
    }, durationMs)
  }

  function dismiss(id: number): void {
    const idx = toasts.value.findIndex((item) => item.id === id)
    if (idx !== -1) {
      toasts.value.splice(idx, 1)
    }
  }

  return {
    toasts,
    dismiss,
    success: (message: string) => push(message, 'success'),
    error: (message: string) => push(message, 'error', 4200),
    info: (message: string) => push(message, 'info'),
  }
}
