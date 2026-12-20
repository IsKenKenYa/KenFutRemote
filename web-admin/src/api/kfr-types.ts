export interface LoginRequest {
  username: string
  password: string
  totp_code?: string
}

export interface LoginResponse {
  token?: string
  access_token?: string
  user?: { id?: string; username?: string; role?: string; disabled?: boolean; totp_enabled?: boolean }
  username?: string
  role?: string
  is_admin?: boolean
  totp_required?: boolean
  requires_totp?: boolean
  message?: string
}

export interface AuthUserProfile {
  id: string
  username: string
  role: string
  disabled: boolean
  created_at: number
  totp_enabled: boolean
}

export interface TotpSetupResponse {
  secret: string
  otpauth_uri: string
  issuer: string
  account: string
}

export interface TotpStatusResponse {
  totp_enabled: boolean
}

export interface AdminOverview {
  online_devices: number
  rendezvous_online_devices?: number
  heartbeat_only_devices?: number
  total_devices: number
  active_relay_sessions: number
  active_tcp_relay_sessions?: number
  active_udp_relay_sessions?: number
  active_ws_relay_sessions?: number
  relay_tx_bps: number
  relay_rx_bps: number
  total_users: number
  server_version: string
  public_key: string
  bootstrap_url: string
  access_code?: string
  signal_ws_url?: string
  derp_ws_url?: string
  udp_relay_addr?: string
  stun_addr?: string
  uptime_secs: number
}

export type DeviceConnectionState = 'rendezvous' | 'heartbeat' | 'offline'

export interface AdminDevice {
  peer_id: string
  device_name?: string
  hostname?: string
  os?: string
  platform?: string
  online: boolean
  rendezvous_online?: boolean
  connection_state?: DeviceConnectionState
  transport?: string | null
  owner?: string
  owner_username?: string
  owner_user_id?: string
  ip?: string | null
  remote_ip?: string | null
  last_seen_unix?: number
  last_seen_at?: string | number
  version?: string
}

export type RelaySessionMode = 'tcp' | 'udp' | 'ws'

export interface AdminRelaySession {
  id: string
  mode?: RelaySessionMode
  protocol?: string
  peer_a?: string
  peer_b?: string
  source_peer_id?: string
  target_peer_id?: string
  forwarded_bytes: number
  tx_bytes?: number
  rx_bytes?: number
  tx_bps?: number
  rx_bps?: number
  rate_limit_mbps?: number
  max_mbps?: number
  created_at_unix?: number
  started_at?: string | number
  duration_secs?: number
}

export interface AdminUser {
  id: string
  username: string
  role?: string
  is_admin?: boolean
  disabled?: boolean
  enabled?: boolean
  totp_enabled?: boolean
  status?: string
  device_count?: number
  created_at_unix?: number
  created_at?: string | number
}

export interface CreateUserRequest {
  username: string
  password: string
  is_admin?: boolean
  role?: 'admin' | 'member'
}

export interface PatchUserRequest {
  disabled?: boolean
  enabled?: boolean
  is_admin?: boolean
  role?: 'admin' | 'member'
}

export interface AdminInvite {
  code: string
  max_uses: number
  used_count: number
  expires_at_unix?: number
  expires_at?: string | number
  created_at_unix?: number
  created_at?: string | number
  created_by?: string
  note?: string
  revoked?: boolean
}

export interface CreateInviteRequest {
  max_uses: number
  ttl_hours: number
  note?: string
}

export interface AdminAuditLog {
  id: string
  actor?: string
  actor_user_id?: string
  actor_username?: string
  action: string
  target?: string
  target_name?: string | null
  detail?: string | null
  ip?: string
  created_at_unix?: number
  created_at?: string | number
}

export interface AdminSettings {
  allow_register: boolean
  relay_max_mbps_per_session: number
}
