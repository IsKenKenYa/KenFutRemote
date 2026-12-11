<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  ChevronRight,
  LayoutDashboard,
  LogOut,
  Menu,
  Monitor,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  ShieldCheck,
  Sun,
  Users,
  X,
} from 'lucide-vue-next'
import BrandLogo from '@/components/BrandLogo.vue'
import { api, getStoredUser } from '@/api/client'
import { useTheme } from '@/composables/useTheme'
import { useToast } from '@/composables/useToast'

interface NavItem {
  name: string
  path: string
  label: string
  icon: typeof LayoutDashboard
}

const navItems: NavItem[] = [
  { name: 'overview', path: '/overview', label: '运行概览', icon: LayoutDashboard },
  { name: 'devices', path: '/devices', label: '设备与会话', icon: Monitor },
  { name: 'users', path: '/users', label: '用户与邀请', icon: Users },
  { name: 'audit', path: '/audit', label: '审计与设置', icon: ShieldCheck },
]

const route = useRoute()
const router = useRouter()
const { theme, toggleTheme } = useTheme()
const toast = useToast()

const collapsed = ref(localStorage.getItem('kfr_admin_sidebar') === 'collapsed')
const mobileOpen = ref(false)
const menuOpen = ref(false)
const menuRef = ref<HTMLElement | null>(null)
const user = ref(getStoredUser())

const currentTitle = computed(() => {
  const found = navItems.find((item) => item.name === route.name)
  return found?.label || '运行概览'
})

const avatarText = computed(() => (user.value.username || 'A').slice(0, 1).toUpperCase())

function toggleCollapsed(): void {
  collapsed.value = !collapsed.value
  localStorage.setItem('kfr_admin_sidebar', collapsed.value ? 'collapsed' : 'expanded')
}

function navigateTo(path: string): void {
  mobileOpen.value = false
  router.push(path)
}

async function handleLogout(): Promise<void> {
  menuOpen.value = false
  try {
    await api.logout()
  } catch {
    // 忽略登出接口异常，确保本地会话已清理
  }
  toast.info('已退出登录')
  router.replace('/login')
}

function onDocumentClick(event: MouseEvent): void {
  if (!menuOpen.value) return
  if (menuRef.value && !menuRef.value.contains(event.target as Node)) {
    menuOpen.value = false
  }
}

onMounted(() => {
  document.addEventListener('click', onDocumentClick)
})

onBeforeUnmount(() => {
  document.removeEventListener('click', onDocumentClick)
})
</script>

<template>
  <div class="min-h-full flex" style="background: var(--bg-window)">
    <!-- 移动端抽屉遮罩 -->
    <div
      v-if="mobileOpen"
      class="fixed inset-0 z-30 lg:hidden"
      style="background: rgba(10, 12, 18, 0.42); backdrop-filter: blur(3px)"
      @click="mobileOpen = false"
    />

    <!-- 左侧可折叠导航栏 -->
    <aside
      class="fixed lg:sticky top-0 left-0 z-40 h-screen flex flex-col border-r shrink-0 transition-[width,transform] duration-200 ease-out"
      :class="[
        collapsed ? 'lg:w-[68px]' : 'lg:w-[236px]',
        mobileOpen ? 'translate-x-0 w-[236px]' : '-translate-x-full lg:translate-x-0',
      ]"
      style="background: var(--bg-sidebar); border-color: var(--border-hairline)"
    >
      <!-- 品牌栏 -->
      <div
        class="h-14 flex items-center gap-2.5 px-4 border-b shrink-0"
        :class="collapsed ? 'lg:justify-center lg:px-0' : ''"
        style="border-color: var(--border-hairline)"
      >
        <BrandLogo :size="24" class="shrink-0" />
        <div v-show="!collapsed || mobileOpen" class="min-w-0 flex-1">
          <div class="text-[14px] font-semibold tracking-tight truncate" style="color: var(--text-primary)">
            KenFutRemote
          </div>
        </div>
        <button
          type="button"
          class="kfr-icon-btn lg:hidden"
          aria-label="关闭侧边栏"
          @click="mobileOpen = false"
        >
          <X :size="16" />
        </button>
      </div>

      <!-- 导航菜单 -->
      <nav class="flex-1 p-2.5 flex flex-col gap-1 overflow-y-auto" aria-label="主导航">
        <button
          v-for="item in navItems"
          :key="item.name"
          type="button"
          class="group relative flex items-center gap-2.5 h-9 rounded-[8px] px-2.5 text-[13px] font-medium cursor-pointer border-0 text-left transition-colors duration-150"
          :class="collapsed && !mobileOpen ? 'lg:justify-center lg:px-0' : ''"
          :style="
            route.name === item.name
              ? { background: 'var(--bg-selected)', color: 'var(--accent-text)' }
              : { background: 'transparent', color: 'var(--text-secondary)' }
          "
          :title="collapsed ? item.label : undefined"
          @click="navigateTo(item.path)"
        >
          <component :is="item.icon" :size="17" class="shrink-0" />
          <span v-show="!collapsed || mobileOpen" class="truncate">{{ item.label }}</span>
        </button>
      </nav>

      <!-- 底部精简信息 -->
      <div
        v-show="!collapsed || mobileOpen"
        class="p-3 border-t text-[11px] flex items-center justify-between"
        style="border-color: var(--border-hairline); color: var(--text-tertiary)"
      >
        <span>kfrs 管理台</span>
        <span class="tabular">单二进制托管</span>
      </div>
    </aside>

    <!-- 主内容区域 -->
    <div class="flex-1 min-w-0 flex flex-col">
      <!-- 顶部栏 -->
      <header
        class="sticky top-0 z-20 h-14 px-4 lg:px-6 flex items-center gap-3 border-b shrink-0"
        style="background: color-mix(in srgb, var(--bg-content) 86%, transparent); backdrop-filter: blur(16px); border-color: var(--border-hairline)"
      >
        <button
          type="button"
          class="kfr-icon-btn lg:hidden"
          aria-label="打开导航"
          @click="mobileOpen = true"
        >
          <Menu :size="18" />
        </button>

        <button
          type="button"
          class="kfr-icon-btn hidden lg:inline-grid"
          :title="collapsed ? '展开侧边栏' : '收起侧边栏'"
          :aria-label="collapsed ? '展开侧边栏' : '收起侧边栏'"
          @click="toggleCollapsed"
        >
          <PanelLeftOpen v-if="collapsed" :size="17" />
          <PanelLeftClose v-else :size="17" />
        </button>

        <!-- 面包屑 -->
        <div class="flex items-center gap-1.5 text-[13px] min-w-0">
          <span class="hidden sm:inline" style="color: var(--text-tertiary)">控制台</span>
          <ChevronRight :size="14" class="hidden sm:inline shrink-0" style="color: var(--text-tertiary)" />
          <span class="font-semibold truncate" style="color: var(--text-primary)">{{ currentTitle }}</span>
        </div>

        <div class="flex-1" />

        <!-- 主题切换 -->
        <button
          type="button"
          class="kfr-icon-btn"
          :title="theme === 'light' ? '切换深色主题' : '切换浅色主题'"
          :aria-label="theme === 'light' ? '切换深色主题' : '切换浅色主题'"
          @click="toggleTheme"
        >
          <Moon v-if="theme === 'light'" :size="17" />
          <Sun v-else :size="17" />
        </button>

        <!-- 管理员头像菜单 -->
        <div ref="menuRef" class="relative">
          <button
            type="button"
            class="flex items-center gap-2 h-8 pl-1 pr-2.5 rounded-full border cursor-pointer transition-colors duration-150"
            style="background: var(--bg-subtle); border-color: var(--border-hairline); color: var(--text-primary)"
            @click="menuOpen = !menuOpen"
          >
            <span
              class="w-6 h-6 rounded-full grid place-items-center text-[12px] font-semibold"
              style="background: var(--accent); color: var(--on-accent)"
            >
              {{ avatarText }}
            </span>
            <span class="text-[12px] font-medium max-w-[110px] truncate hidden sm:inline">
              {{ user.username }}
            </span>
          </button>

          <Transition
            enter-active-class="transition duration-150 ease-out"
            enter-from-class="opacity-0 translate-y-1 scale-95"
            enter-to-class="opacity-100 translate-y-0 scale-100"
            leave-active-class="transition duration-120 ease-in"
            leave-from-class="opacity-100 translate-y-0 scale-100"
            leave-to-class="opacity-0 translate-y-1 scale-95"
          >
            <div
              v-if="menuOpen"
              class="absolute right-0 mt-2 w-48 rounded-[12px] border p-1.5 z-30"
              style="background: var(--bg-elevated); border-color: var(--border-hairline); box-shadow: var(--shadow-2)"
            >
              <div class="px-2.5 py-2 border-b mb-1" style="border-color: var(--border-hairline)">
                <div class="text-[13px] font-semibold truncate" style="color: var(--text-primary)">
                  {{ user.username }}
                </div>
                <div class="text-[11px] mt-0.5" style="color: var(--text-tertiary)">{{ user.role }}</div>
              </div>
              <button
                type="button"
                class="w-full flex items-center gap-2 h-8 px-2.5 rounded-[6px] border-0 bg-transparent text-[13px] cursor-pointer text-left transition-colors duration-120 hover:opacity-90"
                style="color: var(--danger)"
                @click="handleLogout"
              >
                <LogOut :size="15" />
                <span>退出登录</span>
              </button>
            </div>
          </Transition>
        </div>
      </header>

      <!-- 页面视口 -->
      <main class="flex-1 w-full max-w-[1360px] mx-auto px-4 lg:px-6 py-6">
        <RouterView />
      </main>
    </div>
  </div>
</template>
