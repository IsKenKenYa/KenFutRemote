import type {
  AdminAuditLog,
  AdminDevice,
  AdminInvite,
  AdminOverview,
  AdminRelaySession,
  AdminSettings,
  AdminUser,
  CreateInviteRequest,
  CreateUserRequest,
  LoginRequest,
  LoginResponse,
  PatchUserRequest,
} from './kfr-types'

const TOKEN_STORAGE_KEY = 'kfr_admin_token'
const USER_STORAGE_KEY = 'kfr_admin_user'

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

    throw new ApiError(message, response.status, {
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

    const role = res.role === 'admin' || res.is_admin ? '管理员' : res.role || '管理员'
    const user: StoredAdminSession = {
      username: res.username || body.username,
      role,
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
    const data = await request<unknown>('/api/v1/admin/audit-logs')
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
