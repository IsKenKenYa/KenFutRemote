import type {
  AdminAuditLog,
  AdminDevice,
  AdminInvite,
  AdminOverview,
  AdminRelaySession,
  AdminSettings,
  AdminUser,
  AuthUserProfile,
  CreateInviteRequest,
  CreateUserRequest,
  LoginRequest,
  LoginResponse,
  PatchUserRequest,
  TotpSetupResponse,
  TotpStatusResponse,
} from './kfr-types'

const TOKEN_STORAGE_KEY = 'kfr_admin_token'
const USER_STORAGE_KEY = 'kfr_admin_user'

const serverErrorMessages = new Map([
  ['Record already exists', '记录已存在，请检查输入'],
  ['Authentication required or credentials invalid', '登录信息无效，请核对账号和密码或重新登录'],
  ['Administrator access required', '仅管理员可以执行此操作'],
  ['User not found', '用户不存在，请刷新列表'],
  ['Device not found', '设备不存在，请刷新列表'],
  ['Invite not found', '邀请码不存在，请刷新列表'],
  ['Relay session not found', '中继会话不存在，请刷新列表'],
  ['Role must be admin or member', '请选择管理员或普通用户角色'],
  ['Keep at least one enabled administrator', '至少保留一个已启用的管理员账号'],
  ['Use a password of 8–1024 bytes', '密码长度须为 8 至 1024 字节'],
  ['Uses and TTL hours must be positive', '使用次数和有效小时数必须大于 0'],
  ['Relay rate must be 1–100000 Mbps', '中继限速必须在 1 至 100000 Mbps 之间'],
  ['Two-factor authentication is already enabled', '两步验证已处于启用状态'],
  ['Two-factor authentication is not enabled', '两步验证尚未启用'],
  ['Start two-factor setup first', '请先生成两步验证密钥'],
  ['Invalid two-factor verification code', '动态验证码无效或已过期，请核对后重试'],
  ['Provide current password or two-factor code', '请输入当前登录密码或 6 位动态验证码'],
  ['Invalid password or two-factor code', '当前密码或动态验证码不正确'],
  ['Server operation failed', '服务端操作失败，请检查服务端日志']
])

function translateServerError(message: string): string {
  return serverErrorMessages.get(message) ?? message
}

export interface StoredAdminSession {
  username: string
  role: string
}

export class ApiError extends Error {
  status: number
  code?: string
  totpRequired?: boolean

  constructor(message: string, status: number, options?: { code?: string; totpRequired?: boolean }) {
    super(message)
    this.name = 'ApiError'
    this.status = status
    this.code = options?.code
    this.totpRequired = options?.totpRequired
  }
}

export function getAuthToken(): string | null {
  return localStorage.getItem(TOKEN_STORAGE_KEY)
}

export function setAuthSession(token: string, session: StoredAdminSession): void {
  localStorage.setItem(TOKEN_STORAGE_KEY, token)
  localStorage.setItem(USER_STORAGE_KEY, JSON.stringify(session))
}

export function getStoredUser(): StoredAdminSession {
  const raw = localStorage.getItem(USER_STORAGE_KEY)
  if (!raw) {
    return { username: 'admin', role: '管理员' }
  }
  try {
    const parsed = JSON.parse(raw) as Partial<StoredAdminSession>
    return {
      username: parsed.username || 'admin',
      role: parsed.role || '管理员',
    }
  } catch {
    return { username: 'admin', role: '管理员' }
  }
}

export function clearAuthSession(): void {
  localStorage.removeItem(TOKEN_STORAGE_KEY)
  localStorage.removeItem(USER_STORAGE_KEY)
}

type UnauthorizedHandler = () => void
let unauthorizedHandler: UnauthorizedHandler | null = null

export function setUnauthorizedHandler(handler: UnauthorizedHandler): void {
  unauthorizedHandler = handler
}

async function request<T>(path: string, init: RequestInit = {}, auth = true): Promise<T> {
  const headers = new Headers(init.headers)
  if (init.body && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json')
  }
  if (auth) {
    const token = getAuthToken()
    if (token) {
      headers.set('Authorization', `Bearer ${token}`)
    }
  }

  let response: Response
  try {
    response = await fetch(path, { ...init, headers })
  } catch {
    throw new ApiError('无法连接到服务端，请确认 kfrs 正在运行且网络可达', 0)
  }

  const contentType = response.headers.get('content-type') || ''
  const isJson = contentType.includes('application/json')
  const payload = isJson ? await response.json().catch(() => null) : await response.text().catch(() => '')

  if (!response.ok) {
    const obj = payload && typeof payload === 'object' ? (payload as Record<string, unknown>) : null
    const message =
      (typeof obj?.error === 'string' && obj.error) ||
      (typeof obj?.message === 'string' && obj.message) ||
      (typeof payload === 'string' && payload.trim()) ||
      `请求失败（HTTP ${response.status}）`

    const totpRequired =
      Boolean(obj?.totp_required) ||
      Boolean(obj?.requires_totp) ||
      obj?.code === 'totp_required' ||
      /totp|2fa|二步验证|两步验证/i.test(message)

    if (response.status === 401 && auth && !totpRequired) {
      clearAuthSession()
      unauthorizedHandler?.()
    }

    throw new ApiError(translateServerError(message), response.status, {
      code: typeof obj?.code === 'string' ? obj.code : undefined,
      totpRequired,
    })
  }

  return payload as T
}

function unwrapList<T>(data: unknown, keys: string[]): T[] {
  if (Array.isArray(data)) {
    return data as T[]
  }
  if (data && typeof data === 'object') {
    const record = data as Record<string, unknown>
    for (const key of keys) {
      if (Array.isArray(record[key])) {
        return record[key] as T[]
      }
    }
  }
  return []
}

export const api = {
  async login(payload: LoginRequest): Promise<{ token: string; user: StoredAdminSession }> {
    const body: LoginRequest = {
      username: payload.username.trim(),
      password: payload.password,
    }
    if (payload.totp_code && payload.totp_code.trim()) {
      body.totp_code = payload.totp_code.trim()
    }

    const res = await request<LoginResponse>(
      '/api/v1/auth/login',
      {
        method: 'POST',
        body: JSON.stringify(body),
      },
      false,
    )

    if (res.totp_required || res.requires_totp) {
      throw new ApiError('该账号已启用两步验证，请输入 6 位动态验证码', 401, {
        code: 'totp_required',
        totpRequired: true,
      })
    }

    const token = res.token || res.access_token
    if (!token) {
      throw new ApiError('服务端未返回访问令牌，请检查服务端版本', 500)
    }

    const rawRole = res.user?.role ?? res.role
    const isAdmin = rawRole === 'admin' || res.is_admin === true
    if (!isAdmin) {
      try {
        await request<void>(
          '/api/v1/auth/logout',
          { method: 'POST', headers: { Authorization: `Bearer ${token}` } },
          false,
        )
      } catch {
        // 撤销失败时仍拒绝管理后台登录。
      }
      throw new ApiError('仅管理员账号可登录管理后台', 403, { code: 'admin_required' })
    }
    const user: StoredAdminSession = {
      username: res.user?.username || res.username || body.username,
      role: '管理员',
    }
    setAuthSession(token, user)
    return { token, user }
  },

  async logout(): Promise<void> {
    const token = getAuthToken()
    if (!token) {
      clearAuthSession()
      return
    }

    try {
      await request<unknown>(
        '/api/v1/auth/logout',
        { method: 'POST', headers: { Authorization: `Bearer ${token}` } },
        false,
      )
    } finally {
      // 退出请求返回时，用户可能已经重新登录。
      if (getAuthToken() === token) clearAuthSession()
    }
  },

  getMe(): Promise<AuthUserProfile> {
    return request<AuthUserProfile>('/api/v1/auth/me')
  },

  setupTotp(): Promise<TotpSetupResponse> {
    return request<TotpSetupResponse>('/api/v1/auth/totp/setup', {
      method: 'POST',
    })
  },

  enableTotp(code: string): Promise<TotpStatusResponse> {
    return request<TotpStatusResponse>('/api/v1/auth/totp/enable', {
      method: 'POST',
      body: JSON.stringify({ code: code.trim() }),
    })
  },

  disableTotp(payload: { password?: string; code?: string }): Promise<TotpStatusResponse> {
    return request<TotpStatusResponse>('/api/v1/auth/totp/disable', {
      method: 'POST',
      body: JSON.stringify(payload),
    })
  },

  getOverview(): Promise<AdminOverview> {
    return request<AdminOverview>('/api/v1/admin/overview')
  },

  async getDevices(): Promise<AdminDevice[]> {
    const data = await request<unknown>('/api/v1/admin/devices')
    return unwrapList<AdminDevice>(data, ['devices', 'items', 'data'])
  },

  deleteDevice(peerId: string): Promise<void> {
    return request<void>(`/api/v1/admin/devices/${encodeURIComponent(peerId)}`, {
      method: 'DELETE',
    })
  },

  async getSessions(): Promise<AdminRelaySession[]> {
    const data = await request<unknown>('/api/v1/admin/sessions')
    return unwrapList<AdminRelaySession>(data, ['sessions', 'items', 'data'])
  },

  deleteSession(sessionId: string): Promise<void> {
    return request<void>(`/api/v1/admin/sessions/${encodeURIComponent(sessionId)}`, {
      method: 'DELETE',
    })
  },

  async getUsers(): Promise<AdminUser[]> {
    const data = await request<unknown>('/api/v1/admin/users')
    return unwrapList<AdminUser>(data, ['users', 'items', 'data'])
  },

  createUser(payload: CreateUserRequest): Promise<AdminUser> {
    return request<AdminUser>('/api/v1/admin/users', {
      method: 'POST',
      body: JSON.stringify(payload),
    })
  },

  patchUser(id: string, payload: PatchUserRequest): Promise<AdminUser> {
    return request<AdminUser>(`/api/v1/admin/users/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify(payload),
    })
  },

  resetUserPassword(id: string, password: string): Promise<AdminUser> {
    return request<AdminUser>(`/api/v1/admin/users/${encodeURIComponent(id)}/password`, {
      method: 'PUT',
      body: JSON.stringify({ password }),
    })
  },

  updateUserRole(id: string, role: 'admin' | 'member'): Promise<AdminUser> {
    return request<AdminUser>(`/api/v1/admin/users/${encodeURIComponent(id)}/role`, {
      method: 'PUT',
      body: JSON.stringify({ role }),
    })
  },

  async getInvites(): Promise<AdminInvite[]> {
    const data = await request<unknown>('/api/v1/admin/invites')
    return unwrapList<AdminInvite>(data, ['invites', 'items', 'data'])
  },

  createInvite(payload: CreateInviteRequest): Promise<AdminInvite> {
    return request<AdminInvite>('/api/v1/admin/invites', {
      method: 'POST',
      body: JSON.stringify(payload),
    })
  },

  deleteInvite(code: string): Promise<void> {
    return request<void>(`/api/v1/admin/invites/${encodeURIComponent(code)}`, {
      method: 'DELETE',
    })
  },

  async getAuditLogs(): Promise<AdminAuditLog[]> {
    const data = await request<unknown>('/api/v1/admin/audit-logs?limit=1000')
    return unwrapList<AdminAuditLog>(data, ['logs', 'audit_logs', 'items', 'data'])
  },

  getSettings(): Promise<AdminSettings> {
    return request<AdminSettings>('/api/v1/admin/settings')
  },

  updateSettings(payload: AdminSettings): Promise<AdminSettings> {
    return request<AdminSettings>('/api/v1/admin/settings', {
      method: 'PUT',
      body: JSON.stringify(payload),
    })
  },
}
