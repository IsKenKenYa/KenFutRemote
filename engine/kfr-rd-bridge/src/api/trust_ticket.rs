use librustdesk::embedded_cm::{SessionCredential, TrustTicket};
use reqwest::{StatusCode, Url};
use serde_json::{Value, json};

use super::{
    RESPONSE_ERROR,
    http::{async_http_client_for, endpoint, response_error, transport_error},
    same_account_secret, signed_in_server,
};
use crate::config::ServerConfig;

pub(super) fn allows_trust_ticket_api(server: &Url) -> bool {
    matches!(server.scheme(), "https" | "http")
}

pub(crate) enum SessionCredentialError {
    Transient(String),
    Fatal(String),
}

impl From<String> for SessionCredentialError {
    fn from(error: String) -> Self {
        Self::Fatal(error)
    }
}

pub(crate) async fn session_credential(
    peer_id: &str,
    password: String,
) -> Result<SessionCredential, SessionCredentialError> {
    if !password.is_empty() {
        return Ok(SessionCredential::Password(password));
    }
    let Some((server, token)) = signed_in_server() else {
        hbb_common::log::info!("trust-ticket fallback: not_signed_in");
        return Ok(SessionCredential::Password(password));
    };
    let legacy = || SessionCredential::Password(same_account_secret().unwrap_or_default());
    if librustdesk::common::is_direct_ip_access(peer_id) || !allows_trust_ticket_api(&server) {
        hbb_common::log::info!("trust-ticket fallback: direct_address_or_unsupported_api");
        return Ok(legacy());
    }
    let client = async_http_client_for(&server)?;
    let response = client
        .post(endpoint(&server, "/api/v1/sessions/trust-ticket"))
        .bearer_auth(&token)
        .json(&json!({"target_peer_id": peer_id, "bind_target_key": true}))
        .send()
        .await;
    if !signed_in_server().is_some_and(|(current_server, current_token)| {
        current_server == server && current_token == token
    }) {
        hbb_common::log::info!("trust-ticket fallback: account_changed");
        return Ok(SessionCredential::Password(password));
    }
    let response = response.map_err(|error| {
        hbb_common::log::warn!("trust-ticket request failed: transport_error");
        let transient = error.is_timeout() || error.is_connect();
        let message = transport_error(error);
        if transient {
            SessionCredentialError::Transient(message)
        } else {
            SessionCredentialError::Fatal(message)
        }
    })?;
    match response.status() {
        StatusCode::NOT_FOUND => {
            let reason = if response
                .json::<Value>()
                .await
                .is_ok_and(|body| body["error"] == "Device not found")
            {
                "device_not_found"
            } else {
                "unsupported_api"
            };
            hbb_common::log::info!("trust-ticket fallback: {reason}");
            Ok(legacy())
        }
        StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
            hbb_common::log::info!("trust-ticket fallback: unsupported_api");
            Ok(legacy())
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            hbb_common::log::warn!("trust-ticket rejected: account_unauthorized");
            Ok(SessionCredential::Password(password))
        }
        StatusCode::CONFLICT => {
            hbb_common::log::warn!("trust-ticket rejected: device_uuid_mismatch");
            Err(
                "The target device conflicts with its rendezvous registration"
                    .to_owned()
                    .into(),
            )
        }
        status if status.is_success() => {
            let ticket: TrustTicket = response.json().await.map_err(transport_error)?;
            if !signed_in_server()
                .is_some_and(|(current, active)| current == server && active == token)
            {
                hbb_common::log::info!("trust-ticket fallback: account_changed");
                return Ok(SessionCredential::Password(password));
            }
            if ticket.payload.target_peer_id != peer_id {
                hbb_common::log::warn!("trust-ticket rejected: peer_id_mismatch");
                return Err(RESPONSE_ERROR.to_owned().into());
            }
            if !ticket.matches_server_key(&ServerConfig::get().key) {
                hbb_common::log::warn!("trust-ticket rejected: key_mismatch");
                return Err(RESPONSE_ERROR.to_owned().into());
            }
            hbb_common::log::info!("trust-ticket issued");
            Ok(SessionCredential::TrustTicket {
                ticket: ticket.encode().map_err(str::to_owned)?,
                legacy_password: same_account_secret().unwrap_or_default(),
            })
        }
        status => {
            hbb_common::log::warn!("trust-ticket request failed: HTTP {}", status.as_u16());
            let bytes = response.bytes().await.map_err(transport_error)?;
            let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let error = response_error(status, &body, &[&token]);
            if matches!(
                status,
                StatusCode::BAD_GATEWAY
                    | StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::GATEWAY_TIMEOUT
            ) {
                Err(SessionCredentialError::Transient(error))
            } else {
                Err(error.into())
            }
        }
    }
}
