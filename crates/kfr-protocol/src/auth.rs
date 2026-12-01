//! Multi-tenant identity, device ownership, and friend-sharing ACL domain models.

use serde::{Deserialize, Serialize};

/// Role of a user within a tenant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    TenantAdmin,
    Member,
}

impl UserRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TenantAdmin => "tenant_admin",
            Self::Member => "member",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "tenant_admin" => Some(Self::TenantAdmin),
            "member" => Some(Self::Member),
            _ => None,
        }
    }
}

/// Host or client operating system platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePlatform {
    Windows,
    Macos,
    Linux,
    Ios,
    Android,
}

impl DevicePlatform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Macos => "macos",
            Self::Linux => "linux",
            Self::Ios => "ios",
            Self::Android => "android",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "windows" => Some(Self::Windows),
            "macos" => Some(Self::Macos),
            "linux" => Some(Self::Linux),
            "ios" => Some(Self::Ios),
            "android" => Some(Self::Android),
            _ => None,
        }
    }
}

/// Permission level granted when an owner shares a device with another user account (friend sharing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharePermission {
    /// View remote stream only; no mouse/keyboard injection.
    ViewOnly,
    /// Full interactive desktop control (video + audio + keyboard/mouse).
    Control,
    /// Interactive control plus host administration / file access (M2+).
    Admin,
}

impl SharePermission {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ViewOnly => "view_only",
            Self::Control => "control",
            Self::Admin => "admin",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "view_only" => Some(Self::ViewOnly),
            "control" => Some(Self::Control),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }
}

/// Logical tenant boundary (self-hosted default uses a single `"default"` tenant).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tenant {
    pub id: String,
    pub name: String,
    pub max_devices: u32,
    pub max_relay_bitrate_kbps: u32,
    pub created_at_unix: i64,
}

/// User account belonging to a tenant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub tenant_id: String,
    pub username: String,
    pub role: UserRole,
    pub created_at_unix: i64,
}

/// Registered endpoint bound to a specific owner user and tenant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub id: String,
    pub tenant_id: String,
    pub owner_user_id: String,
    pub display_name: String,
    pub platform: DevicePlatform,
    pub public_key_ed25519: String,
    pub last_observed_addr: Option<String>,
    pub last_seen_unix: i64,
    pub created_at_unix: i64,
}

/// Explicit cross-account grant allowing `grantee_user_id` to connect to `device_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceShare {
    pub id: String,
    pub device_id: String,
    pub owner_user_id: String,
    pub grantee_user_id: String,
    pub permission: SharePermission,
    /// Optional per-share relay bandwidth cap overriding the tenant default.
    pub max_relay_bitrate_kbps: Option<u32>,
    /// Optional Unix timestamp expiry (`None` = until revoked).
    pub expires_at_unix: Option<i64>,
    pub created_at_unix: i64,
}

impl DeviceShare {
    pub fn is_active(&self, now_unix: i64) -> bool {
        self.expires_at_unix.is_none_or(|exp| now_unix < exp)
    }
}

/// Result of checking whether a requesting user may connect to a target device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessDecision {
    pub allowed: bool,
    pub effective_permission: Option<SharePermission>,
    pub effective_max_relay_bitrate_kbps: u32,
    pub is_owner: bool,
}
