use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use hbb_common::{
    sodiumoxide,
    tokio::{
        self,
        net::{UdpSocket, lookup_host},
        time::timeout,
    },
};
use reqwest::Url;
use serde_json::{Value, json};
use tokio_tungstenite::{
    connect_async_tls_with_config,
    tungstenite::{Error as WsError, client::IntoClientRequest, protocol::WebSocketConfig},
};

use super::{udp_channel::MediaEndpoint, usb_wired, ws_signal_client::tls_connector};
use crate::{
    api::http::http_client_for,
    config::{STATE, ServerConfig},
};

const PROBE_TIMEOUT: Duration = Duration::from_millis(2_000);
const KFRU_REGISTER: u8 = 0x01;
const KFRU_REGISTER_ACK: u8 = 0x81;
const KFRU_HEADER_BYTES: usize = 24;

pub(crate) fn run() -> Result<Value, String> {
    let (runtime, assembly) = {
        let state = STATE.lock().map_err(|_| "Bridge is unavailable")?;
        let bridge = state.as_ref().ok_or("Bridge is not initialized")?;
        (bridge.runtime.handle().clone(), bridge.assembly.clone())
    };
    let server = ServerConfig::get();
    let direct_paths = inspect_direct_paths();
    let host_ready = {
        let mut assembly = assembly.lock().map_err(|_| "Assembly is unavailable")?;
        let et = assembly.easytier.status();
        let apollo = assembly.apollo.status();
        json!({
            "easytier_available": et.available,
            "easytier_running": et.running,
            "apollo_available": apollo.available,
            "apollo_running": apollo.running,
        })
    };

    let (api, stun, udp_relay, ws_relay) = runtime.block_on(async {
        tokio::join!(
            probe_api(server.api_server.clone()),
            probe_stun(server.stun_addr.clone(), server.id_server.clone()),
            probe_udp_relay(server.udp_relay_addr.clone()),
            probe_ws_relay(server.derp_ws_url.clone()),
        )
    });

    let summary = build_summary(&api, &stun, &udp_relay, &ws_relay, &direct_paths);
    let checked_at_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);

    Ok(json!({
        "checked_at_unix_ms": checked_at_unix_ms,
        "api": api,
        "stun": stun,
        "udp_relay": udp_relay,
        "ws_relay": ws_relay,
        "direct_paths": direct_paths,
        "host_ready": host_ready,
        "summary": summary,
    }))
}

async fn probe_api(api_server: String) -> Value {
    let trimmed = api_server.trim().to_owned();
    if trimmed.is_empty() {
        return json!({"configured": false, "reachable": false, "rtt_ms": null, "probe_depth": "none", "detail": "未配置服务器地址"});
    }
    let Ok(mut url) = Url::parse(&trimmed) else {
        return json!({"configured": true, "reachable": false, "rtt_ms": null, "probe_depth": "none", "detail": "服务器地址格式无效"});
    };
    let bootstrap_url = url.join("/api/v1/bootstrap").unwrap_or_else(|_| {
        url.set_path("/api/v1/bootstrap");
        url
    });
    let display = bootstrap_url.as_str().to_owned();
    let started = Instant::now();
    let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let client = http_client_for(&bootstrap_url)?;
        let resp = client
            .get(bootstrap_url)
            .timeout(PROBE_TIMEOUT)
            .send()
            .map_err(|err| err.without_url().to_string())?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("HTTP {}", resp.status().as_u16()))
        }
    })
    .await;
    let rtt_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(Ok(())) => json!({"configured": true, "reachable": true, "rtt_ms": rtt_ms, "probe_depth": "http_bootstrap", "detail": display}),
        Ok(Err(error)) => json!({"configured": true, "reachable": false, "rtt_ms": null, "probe_depth": "http_bootstrap", "detail": error}),
        Err(_) => json!({"configured": true, "reachable": false, "rtt_ms": null, "probe_depth": "http_bootstrap", "detail": "探测任务中断"}),
    }
}

async fn probe_stun(stun_addr: String, id_server: String) -> Value {
    let target = if !stun_addr.trim().is_empty() {
        stun_addr.trim().to_owned()
    } else {
        id_server.trim().to_owned()
    };
    if target.is_empty() {
        return json!({"configured": false, "reachable": false, "rtt_ms": null, "reflexive_addr": null, "probe_depth": "none", "detail": "未配置 STUN 地址"});
    }
    let addr = match resolve_socket_addr(&target, 21116).await {
        Ok(addr) => addr,
        Err(detail) => {
            return json!({"configured": true, "reachable": false, "rtt_ms": null, "reflexive_addr": null, "probe_depth": "dns", "detail": detail});
        }
    };
    let Ok(endpoint) = MediaEndpoint::open() else {
        return json!({"configured": true, "reachable": false, "rtt_ms": null, "reflexive_addr": null, "probe_depth": "none", "detail": "本机 UDP 端口打开失败"});
    };
    let started = Instant::now();
    match timeout(PROBE_TIMEOUT, endpoint.reflexive_address(addr)).await {
        Ok(Ok(reflexive)) => {
            let rtt_ms = started.elapsed().as_millis() as u64;
            json!({
                "configured": true,
                "reachable": true,
                "rtt_ms": rtt_ms,
                "reflexive_addr": reflexive.to_string(),
                "probe_depth": "stun_binding",
                "detail": target,
            })
        }
        Ok(Err(error)) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "reflexive_addr": null,
            "probe_depth": "stun_binding",
            "detail": format!("UDP STUN 无响应（{}）", error.kind()),
        }),
        Err(_) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "reflexive_addr": null,
            "probe_depth": "stun_binding",
            "detail": "UDP STUN 超时，当前网络可能拦截 UDP",
        }),
    }
}

/// 发送真实 24 字节 KFRU REGISTER 探测包并等待 KFRU REGISTER_ACK，杜绝仅解析域名就误报可达。
pub(crate) async fn probe_udp_relay(udp_relay_addr: String) -> Value {
    let target = udp_relay_addr.trim().to_owned();
    if target.is_empty() {
        return json!({"configured": false, "reachable": false, "rtt_ms": null, "probe_depth": "none", "detail": "未配置 UDP 中继地址"});
    }
    let addr = match resolve_socket_addr(&target, 21118).await {
        Ok(addr) => addr,
        Err(detail) => {
            return json!({"configured": true, "reachable": false, "rtt_ms": null, "probe_depth": "dns", "detail": detail});
        }
    };
    let bind_addr: SocketAddr = if addr.is_ipv6() {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    };
    let socket = match UdpSocket::bind(bind_addr).await {
        Ok(socket) => socket,
        Err(error) => {
            return json!({"configured": true, "reachable": false, "rtt_ms": null, "probe_depth": "handshake", "detail": format!("UDP 套接字创建失败（{}）", error.kind())});
        }
    };
    let _ = sodiumoxide::init();
    let mut token = [0u8; 16];
    sodiumoxide::randombytes::randombytes_into(&mut token);
    let mut packet = [0u8; KFRU_HEADER_BYTES];
    packet[..4].copy_from_slice(b"KFRU");
    packet[4] = KFRU_REGISTER;
    packet[8..24].copy_from_slice(&token);

    let started = Instant::now();
    if let Err(error) = socket.send_to(&packet, addr).await {
        return json!({"configured": true, "reachable": false, "rtt_ms": null, "probe_depth": "handshake", "detail": format!("UDP 发包失败（{}）", error.kind())});
    }
    let mut buf = [0u8; 64];
    let handshake = timeout(PROBE_TIMEOUT, async {
        loop {
            let (len, from) = socket.recv_from(&mut buf).await?;
            if from == addr && len >= KFRU_HEADER_BYTES && &buf[..4] == b"KFRU" && buf[4] == KFRU_REGISTER_ACK && buf[8..24] == token {
                return Ok::<(), std::io::Error>(());
            }
        }
    })
    .await;
    match handshake {
        Ok(Ok(())) => json!({
            "configured": true,
            "reachable": true,
            "rtt_ms": started.elapsed().as_millis() as u64,
            "probe_depth": "handshake",
            "detail": addr.to_string(),
        }),
        Ok(Err(error)) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "probe_depth": "handshake",
            "detail": format!("UDP 中继无握手响应（{}）", error.kind()),
        }),
        Err(_) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "probe_depth": "handshake",
            "detail": "UDP 中继握手超时，端口可能被防火墙拦截或服务未监听",
        }),
    }
}

/// 发起真实 TLS + WebSocket 升级探测，仅当握手到达 /api/v1/relay/ws（101/401/400）才判定可达。
pub(crate) async fn probe_ws_relay(derp_ws_url: String) -> Value {
    let target = derp_ws_url.trim().to_owned();
    if target.is_empty() {
        return json!({"configured": false, "reachable": false, "rtt_ms": null, "probe_depth": "none", "detail": "未配置 HTTPS 隧道中继地址"});
    }
    let Ok(mut url) = Url::parse(&target) else {
        return json!({"configured": true, "reachable": false, "rtt_ms": null, "probe_depth": "none", "detail": "隧道中继地址格式无效"});
    };
    if !matches!(url.scheme(), "ws" | "wss") {
        return json!({"configured": true, "reachable": false, "rtt_ms": null, "probe_depth": "none", "detail": "仅支持 ws/wss 隧道地址"});
    }
    url.query_pairs_mut().append_pair("uuid", "kfr-doctor-probe");
    let Ok(request) = url.as_str().into_client_request() else {
        return json!({"configured": true, "reachable": false, "rtt_ms": null, "probe_depth": "tls_websocket", "detail": "无法构建 WebSocket 探测请求"});
    };
    let limits = WebSocketConfig::default().max_message_size(Some(4096));
    let started = Instant::now();
    let result = timeout(
        PROBE_TIMEOUT,
        connect_async_tls_with_config(request, Some(limits), true, tls_connector(&url)),
    )
    .await;
    let rtt_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(Ok((mut socket, _))) => {
            let _ = socket.close(None).await;
            json!({
                "configured": true,
                "reachable": true,
                "rtt_ms": rtt_ms,
                "probe_depth": "tls_websocket",
                "detail": target,
            })
        }
        Ok(Err(WsError::Http(response))) if matches!(response.status().as_u16(), 400 | 401 | 403) => {
            // /api/v1/relay/ws 需鉴权或参数校验，返回 401/400 说明 TLS 与 WS 路由本身已正常响应。
            json!({
                "configured": true,
                "reachable": true,
                "rtt_ms": rtt_ms,
                "probe_depth": "tls_websocket",
                "detail": target,
            })
        }
        Ok(Err(WsError::Http(response))) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "probe_depth": "tls_websocket",
            "detail": format!("隧道端点返回 HTTP {}，请确认服务端版本", response.status().as_u16()),
        }),
        Ok(Err(error)) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "probe_depth": "tls_websocket",
            "detail": format!("TLS/WebSocket 握手失败（{error}）"),
        }),
        Err(_) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "probe_depth": "tls_websocket",
            "detail": "TLS/WebSocket 握手超时",
        }),
    }
}

async fn resolve_socket_addr(raw: &str, default_port: u16) -> Result<SocketAddr, String> {
    if let Ok(addr) = raw.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let with_port = if raw.contains(':') && !raw.starts_with('[') && raw.matches(':').count() == 1 {
        raw.to_owned()
    } else if raw.starts_with('[') && raw.contains("]:") {
        raw.to_owned()
    } else if raw.contains(':') {
        format!("[{raw}]:{default_port}")
    } else {
        format!("{raw}:{default_port}")
    };
    let mut addrs = timeout(PROBE_TIMEOUT, lookup_host(with_port))
        .await
        .map_err(|_| "域名解析超时".to_owned())?
        .map_err(|err| format!("域名解析失败（{}）", err.kind()))?;
    addrs.next().ok_or_else(|| "未解析到可用地址".to_owned())
}

fn inspect_direct_paths() -> Value {
    let usb_wired = usb_wired::enumerate().map_or(0, |list| list.len());
    let mut lan_v4 = 0usize;
    let mut tailscale_vip = 0usize;
    let mut global_ipv6 = 0usize;
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for iface in interfaces {
            if iface.is_loopback() {
                continue;
            }
            match iface.ip() {
                IpAddr::V4(ip) => {
                    if super::is_tailscale(IpAddr::V4(ip)) {
                        tailscale_vip += 1;
                    } else if ip.is_private() {
                        lan_v4 += 1;
                    }
                }
                IpAddr::V6(ip) => {
                    if ip.segments()[0] & 0xe000 == 0x2000 {
                        global_ipv6 += 1;
                    }
                }
            }
        }
    }
    json!({
        "usb_wired": usb_wired,
        "lan_v4": lan_v4,
        "tailscale_vip": tailscale_vip,
        "global_ipv6": global_ipv6,
    })
}

fn build_summary(
    api: &Value,
    stun: &Value,
    udp_relay: &Value,
    ws_relay: &Value,
    direct_paths: &Value,
) -> String {
    let api_ok = api["reachable"].as_bool().unwrap_or(false);
    let api_cfg = api["configured"].as_bool().unwrap_or(false);
    let stun_ok = stun["reachable"].as_bool().unwrap_or(false);
    let ws_ok = ws_relay["reachable"].as_bool().unwrap_or(false);
    let udp_ok = udp_relay["reachable"].as_bool().unwrap_or(false);
    let ipv6 = direct_paths["global_ipv6"].as_u64().unwrap_or(0);
    let lan = direct_paths["lan_v4"].as_u64().unwrap_or(0);
    let usb = direct_paths["usb_wired"].as_u64().unwrap_or(0);

    if !api_cfg {
        return if usb > 0 || lan > 0 {
            "未配置远端服务器，当前支持局域网或有线直连。".into()
        } else {
            "未配置服务器地址，请先在「设置 → 网络」同步配置。".into()
        };
    }
    if !api_ok {
        return "无法访问服务器控制接口，请检查服务器地址、端口放行与 TLS 配置。".into();
    }
    if stun_ok && ipv6 > 0 && udp_ok {
        return "公网 IPv6、UDP 打洞与 UDP 中继握手均正常，优先直连不消耗服务器带宽。".into();
    }
    if stun_ok && udp_ok {
        return "UDP 打洞与中继握手正常，跨网可自动优先直连并由低延迟中继兜底。".into();
    }
    if (!stun_ok || !udp_ok) && ws_ok {
        return "UDP 链路受限，已验证 HTTPS 隧道中继握手可用，可自动穿透受限防火墙。".into();
    }
    "服务器控制面可达，但 UDP 中继与隧道中继握手均失败，请检查防火墙与服务端监听状态。".into()
}
