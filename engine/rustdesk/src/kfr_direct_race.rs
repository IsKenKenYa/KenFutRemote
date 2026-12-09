use std::{
    collections::HashSet,
    future::Future,
    net::{IpAddr, SocketAddr},
};

use hbb_common::futures::{future::select_ok, FutureExt};

pub(crate) const MAX_CANDIDATES: usize = 8;
pub(crate) const PROBE_TIMEOUT_MS: u64 = 1_000;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum DirectNetwork {
    Tailscale,
    EasyTier,
    GlobalIpv6,
}

pub(crate) fn classify(ip: IpAddr) -> Option<DirectNetwork> {
    match ip {
        IpAddr::V4(ip) => match ip.octets() {
            [100, 64..=127, ..] => Some(DirectNetwork::Tailscale),
            [10, 144, ..] => Some(DirectNetwork::EasyTier),
            _ => None,
        },
        // 2000::/3 是全局单播地址空间。文档地址和已废弃的 6to4 不用于探测。
        IpAddr::V6(ip) if ip.segments()[0] & 0xe000 == 0x2000 => {
            let [first, second, ..] = ip.segments();
            if (first == 0x2001 && second == 0x0db8) || first == 0x2002 || first == 0x3fff {
                return None;
            }
            Some(DirectNetwork::GlobalIpv6)
        }
        _ => None,
    }
}

pub(crate) fn ordered_candidates(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut seen = HashSet::new();
    let mut candidates = addrs
        .into_iter()
        .filter(|addr| addr.port() != 0 && seen.insert(*addr))
        .filter_map(|addr| Some((classify(addr.ip())?, addr)))
        .collect::<Vec<_>>();
    candidates.sort_unstable();
    candidates
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(|(_, addr)| addr)
        .collect()
}

/// 返回首个成功结果。所有探测归当前 future 所有，返回时关闭剩余连接。
pub(crate) async fn race<T, E, F, G>(
    candidates: impl IntoIterator<Item = SocketAddr>,
    connect: impl Fn(SocketAddr) -> F,
    standard: G,
) -> Result<T, E>
where
    F: Future<Output = Result<T, E>> + Send,
    G: Future<Output = Result<T, E>> + Send,
{
    let mut attempts = candidates
        .into_iter()
        .map(|addr| connect(addr).boxed())
        .collect::<Vec<_>>();
    attempts.push(standard.boxed());
    select_ok(attempts).await.map(|(winner, _)| winner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hbb_common::tokio::{
        self,
        net::{TcpListener, TcpStream},
        time::{timeout, Duration},
    };

    #[test]
    fn kfr_classifies_overlay_and_global_ipv6_ranges() {
        use DirectNetwork::*;
        for (ip, expected) in [
            ("100.64.0.0", Some(Tailscale)),
            ("100.127.255.255", Some(Tailscale)),
            ("100.63.255.255", None),
            ("100.128.0.0", None),
            ("10.144.0.0", Some(EasyTier)),
            ("10.144.255.255", Some(EasyTier)),
            ("10.145.0.0", None),
            ("2606:4700::1", Some(GlobalIpv6)),
            ("fe80::1", None),
            ("febf::1", None),
            ("fc00::1", None),
            ("::1", None),
            ("::", None),
            ("ff02::1", None),
            ("::ffff:100.64.1.2", None),
            ("2001:db8::1", None),
        ] {
            assert_eq!(classify(ip.parse().unwrap()), expected, "{ip}");
        }
    }

    #[test]
    fn kfr_orders_and_deduplicates_direct_candidates() {
        let v6 = "[2606:4700::1]:21118".parse().unwrap();
        let tailscale = "100.70.0.1:21118".parse().unwrap();
        let easytier = "10.144.0.1:21118".parse().unwrap();
        assert_eq!(
            ordered_candidates([
                v6,
                easytier,
                tailscale,
                tailscale,
                "100.64.0.1:0".parse().unwrap()
            ]),
            [tailscale, easytier, v6],
        );
    }

    #[tokio::test]
    async fn kfr_race_uses_a_working_candidate_after_a_failed_standard_leg() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let winner = race([addr], TcpStream::connect, async {
            Err(std::io::Error::other("standard leg unavailable"))
        })
        .await
        .unwrap();
        assert_eq!(winner.peer_addr().unwrap(), addr);
    }

    #[tokio::test]
    async fn kfr_race_returns_first_success_and_closes_losing_tcp_probe() {
        use tokio::io::AsyncReadExt;

        let slow = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fast = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow_addr = slow.local_addr().unwrap();
        let fast_addr = fast.local_addr().unwrap();
        let connected = tokio::sync::Notify::new();
        let winner = race(
            [slow_addr],
            |addr| {
                let connected = &connected;
                async move {
                    let _stream = TcpStream::connect(addr).await?;
                    connected.notify_one();
                    std::future::pending().await
                }
            },
            async {
                connected.notified().await;
                TcpStream::connect(fast_addr).await
            },
        )
        .await
        .unwrap();
        assert_eq!(winner.peer_addr().unwrap(), fast_addr);
        let (mut losing_socket, _) = slow.accept().await.unwrap();
        let mut byte = [0];
        assert_eq!(
            timeout(Duration::from_secs(1), losing_socket.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }
}
