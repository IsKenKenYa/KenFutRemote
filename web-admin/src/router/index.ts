import { createRouter, createWebHashHistory } from 'vue-router'
import { getAuthToken, setUnauthorizedHandler } from '@/api/client'
import AdminLayout from '@/layouts/AdminLayout.vue'
import AuditSettingsView from '@/views/AuditSettingsView.vue'
import DevicesSessionsView from '@/views/DevicesSessionsView.vue'
import LoginView from '@/views/LoginView.vue'
import OverviewView from '@/views/OverviewView.vue'
import UsersInvitesView from '@/views/UsersInvitesView.vue'

export const router = createRouter({
  history: createWebHashHistory(),
  routes: [
    {
      path: '/login',
      name: 'login',
      component: LoginView,
      meta: { public: true },
    },
    {
      path: '/',
      component: AdminLayout,
      redirect: '/overview',
      children: [
        {
          path: 'overview',
          name: 'overview',
          component: OverviewView,
        },
        {
          path: 'devices',
          name: 'devices',
          component: DevicesSessionsView,
        },
        {
          path: 'users',
          name: 'users',
          component: UsersInvitesView,
        },
        {
          path: 'audit',
          name: 'audit',
          component: AuditSettingsView,
        },
      ],
    },
    {
      path: '/:pathMatch(.*)*',
      redirect: '/overview',
    },
  ],
})

router.beforeEach((to) => {
  const hasToken = Boolean(getAuthToken())
  if (!to.meta.public && !hasToken) {
    return { name: 'login', query: to.fullPath !== '/overview' ? { redirect: to.fullPath } : undefined }
  }
  if (to.name === 'login' && hasToken) {
    return { name: 'overview' }
  }
  return true
})

setUnauthorizedHandler(() => {
  if (router.currentRoute.value.name !== 'login') {
    router.replace({ name: 'login' })
  }
})
