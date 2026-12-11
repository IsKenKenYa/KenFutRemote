import { ref } from 'vue'

export type ThemeMode = 'light' | 'dark'

const STORAGE_KEY = 'kfr_admin_theme'

function resolveInitialTheme(): ThemeMode {
  const saved = localStorage.getItem(STORAGE_KEY)
  if (saved === 'light' || saved === 'dark') {
    return saved
  }
  return window.matchMedia?.('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
}

const theme = ref<ThemeMode>('light')

function applyTheme(next: ThemeMode): void {
  theme.value = next
  document.documentElement.dataset.theme = next
  localStorage.setItem(STORAGE_KEY, next)
}

export function initTheme(): void {
  applyTheme(resolveInitialTheme())
}

export function useTheme() {
  function toggleTheme(): void {
    applyTheme(theme.value === 'light' ? 'dark' : 'light')
  }

  return {
    theme,
    setTheme: applyTheme,
    toggleTheme,
  }
}
