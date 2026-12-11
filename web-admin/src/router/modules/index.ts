import { AppRouteRecord } from '@/types/router'
import { dashboardRoutes } from './dashboard'
import { kfrRoutes } from './kfr'

/**
 * 导出 KenFutRemote 控制台全部业务路由
 */
export const routeModules: AppRouteRecord[] = [dashboardRoutes, ...kfrRoutes]
