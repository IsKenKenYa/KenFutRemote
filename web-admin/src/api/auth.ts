import { getStoredUser } from './kfr-client'

/**
 * 获取当前登录管理员信息（本地会话直接返回，避免请求不存在的 mock 接口）
 */
export async function fetchGetUserInfo(): Promise<Api.Auth.UserInfo> {
  const stored = getStoredUser()
  return {
    userId: 1,
    userName: stored.username || 'admin',
    roles: ['R_SUPER', 'R_ADMIN'],
    buttons: [],
    email: '',
    avatar: ''
  }
}
