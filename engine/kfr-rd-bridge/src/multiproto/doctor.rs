use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use hbb_common::tokio::{
    self,
    net::{TcpStream, lookup_host},
    time::timeout,
};
use reqwest::Url;
use serde_json::{Value, json};

use super::{udp_channel::MediaEndpoint, usb_wired};
use crate::{
    api::http::http_client_for,
    config::{STATE, ServerConfig},
};

const PROBE_TIMEOUT: Duration = Duration::from_millis(2_000);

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
        return json!({"configured": false, "reachable": false, "rtt_ms": null, "detail": "未配置服务器地址"});
    }
    let Ok(mut url) = Url::parse(&trimmed) else {
        return json!({"configured": true, "reachable": false, "rtt_ms": null, "detail": "服务器地址格式无效"});
    };
    let bootstrap_url = url
        .join("/api/v1/bootstrap")
        .unwrap_or_else(|_| {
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
        Ok(Ok(())) => json!({"configured": true, "reachable": true, "rtt_ms": rtt_ms, "detail": display}),
        Ok(Err(error)) => json!({"configured": true, "reachable": false, "rtt_ms": null, "detail": error}),
        Err(_) => json!({"configured": true, "reachable": false, "rtt_ms": null, "detail": "探测任务中断"}),
    }
}

async fn probe_stun(stun_addr: String, id_server: String) -> Value {
    let target = if !stun_addr.trim().is_empty() {
        stun_addr.trim().to_owned()
    } else {
        id_server.trim().to_owned()
    };
    if target.is_empty() {
        return json!({"configured": false, "reachable": false, "rtt_ms": null, "reflexive_addr": null, "detail": "未配置 STUN 地址"});
    }
    let addr = match resolve_socket_addr(&target, 21116).await {
        Ok(addr) => addr,
        Err(detail) => {
            return json!({"configured": true, "reachable": false, "rtt_ms": null, "reflexive_addr": null, "detail": detail});
        }
    };
    let Ok(endpoint) = MediaEndpoint::open() else {
        return json!({"configured": true, "reachable": false, "rtt_ms": null, "reflexive_addr": null, "detail": "本机 UDP 端口打开失败"});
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
                "detail": target,
            })
        }
        Ok(Err(error)) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "reflexive_addr": null,
            "detail": format!("UDP STUN 无响应（{}）", error.kind()),
        }),
        Err(_) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "reflexive_addr": null,
            "detail": "UDP STUN 超时，当前网络可能拦截 UDP",
        }),
    }
}

async fn probe_udp_relay(udp_relay_addr: String) -> Value {
    let target = udp_relay_addr.trim().to_owned();
    if target.is_empty() {
        return json!({"configured": false, "reachable": false, "detail": "未配置 UDP 中继地址"});
    }
    match resolve_socket_addr(&target, 21118).await {
        Ok(addr) => json!({"configured": true, "reachable": true, "detail": addr.to_string()}),
        Err(detail) => json!({"configured": true, "reachable": false, "detail": detail}),
    }
}

async fn probe_ws_relay(derp_ws_url: String) -> Value {
    let target = derp_ws_url.trim().to_owned();
    if target.is_empty() {
        return json!({"configured": false, "reachable": false, "rtt_ms": null, "detail": "未配置 HTTPS 隧道中继地址"});
    }
    let Ok(url) = Url::parse(&target) else {
        return json!({"configured": true, "reachable": false, "rtt_ms": null, "detail": "隧道中继地址格式无效"});
    };
    let Some(host) = url.host_str() else {
        return json!({"configured": true, "reachable": false, "rtt_ms": null, "detail": "缺少主机名"});
    };
    let port = url.port_or_known_default().unwrap_or(443);
    let started = Instant::now();
    match timeout(PROBE_TIMEOUT, TcpStream::connect((host, port))).await {
        Ok(Ok(_)) => json!({
            "configured": true,
            "reachable": true,
            "rtt_ms": started.elapsed().as_millis() as u64,
            "detail": target,
        }),
        Ok(Err(error)) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "detail": format!("TCP 连接失败（{}）", error.kind()),
        }),
        Err(_) => json!({
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "detail": "连接超时",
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
    if stun_ok && ipv6 > 0 {
        return "公网 IPv6 与 UDP 打洞均可用，优先走直连不消耗服务器带宽。".into();
    }
    if stun_ok && udp_ok {
        return "UDP 打洞与中继链路正常，跨网可自动优先直连并由低延迟中继兜底。".into();
    }
    if !stun_ok && ws_ok {
        return "当前网络可能限制了 UDP，已检测到 HTTPS 隧道中继可用，可自动穿透受限防火墙。".into();
    }
    "服务器控制面可达，但中继与打洞探测受限，请检查防火墙与安全组端口放行。".into()
}
