import { AppRouteRecord } from '@/types/router'

export const kfrRoutes: AppRouteRecord[] = [
  {
    name: 'KfrDevicesRoot',
    path: '/devices',
    component: '/index/index',
    meta: {
      title: '设备与会话',
      icon: 'ri:computer-line',
      roles: ['R_SUPER', 'R_ADMIN']
    },
    children: [
      {
        path: 'index',
        name: 'KfrDevices',
        component: '/kfr/devices',
        meta: {
          title: '设备与会话',
          icon: 'ri:computer-line',
          keepAlive: false
        }
      }
    ]
  },
  {
    name: 'KfrUsersRoot',
    path: '/users',
    component: '/index/index',
    meta: {
      title: '用户与邀请码',
      icon: 'ri:user-settings-line',
      roles: ['R_SUPER', 'R_ADMIN']
    },
    children: [
      {
        path: 'index',
        name: 'KfrUsers',
        component: '/kfr/users',
        meta: {
          title: '用户与邀请码',
          icon: 'ri:user-settings-line',
          keepAlive: false
        }
      }
    ]
  },
  {
    name: 'KfrAuditRoot',
    path: '/audit',
    component: '/index/index',
    meta: {
      title: '审计与设置',
      icon: 'ri:shield-check-line',
      roles: ['R_SUPER', 'R_ADMIN']
    },
    children: [
      {
        path: 'index',
        name: 'KfrAudit',
        component: '/kfr/audit',
        meta: {
          title: '审计与设置',
          icon: 'ri:shield-check-line',
          keepAlive: false
        }
      }
    ]
  },
  {
    name: 'KfrSettings',
    path: '/kfr/settings',
    component: '/kfr/audit',
    meta: {
      title: '系统设置',
      isHide: true,
      keepAlive: false,
      roles: ['R_SUPER', 'R_ADMIN']
    }
  }
]
