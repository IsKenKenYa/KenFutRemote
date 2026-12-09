# Third-Party Open-Source Notices & License Compliance

KenFutRemote is licensed under the **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)**.

## License Compatibility & Combination Model

- **AGPL-3.0 + GPL-3.0 (GPLv3 §13 / AGPLv3 §13)**: Under Section 13 of both the GNU AGPLv3 and GNU GPLv3, works licensed under AGPL-3.0 (including `kfr-core` and `kfr-daemon`) may be legally combined with works licensed under GPL-3.0 (including adapted CrossDesk helpers). The combined work remains subject to AGPL-3.0 for network interaction, while the GPL-3.0 components retain their original GPL-3.0 terms and copyright notices.
- **AGPL-3.0 + LGPL-3.0**: LGPL-3.0 components may be combined into an AGPL-3.0 work (and redistributed under LGPL-3.0 / GPL-3.0 / AGPL-3.0 terms as applicable) while preserving upstream copyright and license notices.
- **Clean-Room Design & Attribution**: Every file adapted or ported from third-party open-source repositories retains its upstream copyright line and SPDX license identifier.

## Upstream Open-Source Projects Referenced & Adapted

| Project | Repository | Reference Commit | Upstream License | Role in KenFutRemote |
| --- | --- | --- | --- | --- |
| **CrossDesk** | `https://github.com/kunkundi/crossdesk` | `cc2ca42` | GPL-3.0-only | Ported & adapted: Windows Session 0 service desktop/SAS helpers (`kfr-daemon/src/modules/win_session/`), Windows IDD & macOS `CGVirtualDisplay` runtime virtual display controllers (`kfr-daemon/src/modules/virtual_display/{windows_idd,macos_cg}.rs`, macOS runtime lookup originally adapted from Snug 2.8.0 MIT), Windows privacy screen guard (`kfr-daemon/src/modules/privacy_screen/{controller,windows_backend}.rs`), cross-platform lazy-materialization file clipboard (`kfr-core/src/extensions/clipboard/materializer.rs`), and OS-native file clipboard offers (`apps/macos/.../Host/MacFileClipboardOffer.swift` from `clipboard_file_offer.mm`, `apps/windows/Media/WindowsFileClipboardOffer.cs` from `clipboard_file_offer.cpp`) |
| **crossdesk-server** | `https://github.com/kunkundi/crossdesk-server` | `0212530` | LGPL-3.0 | Reference for lightweight signaling registration and relay session coordination |
| **MiniRTC** | `https://github.com/kunkundi/minirtc` | `eb20825` | LGPL-3.0 | Reference for transport metrics and cross-platform media pipeline modularity |
| **EasyTier** | `https://github.com/EasyTier/EasyTier` | `dbd665d247bfdb50a5a31e9897c72dc0a3e44154` | LGPL-3.0 | STUN mapping comparison, coordinated cone and IPv6 punching, predictable symmetric NAT port steps, bounded randomized port probes, and UPnP/NAT-PMP gateway discovery. References include `easytier-core/src/connectivity/{stun,hole_punch/udp}` and `easytier/src/common/upnp.rs`. |
| **RustDesk** | `https://github.com/rustdesk/rustdesk` | `e78e6ab` | AGPL-3.0 | Ported & adapted: Windows Session 0 `OpenInputDesktop`/`SetThreadDesktop`/`CreateProcessAsUserW`/`SendSAS` (`kfr-daemon/src/modules/win_session/`), IDD virtual display dynamic loader (`kfr-daemon/src/modules/virtual_display/windows_idd.rs`), Windows `WDA_EXCLUDEFROMCAPTURE` privacy screen (`kfr-daemon/src/modules/privacy_screen/{controller,windows_backend}.rs`), Windows foreground `WH_KEYBOARD_LL` hook (`apps/windows/Views/Win32KeyboardHook.cs`), macOS Carbon `kVK_*` <-> Set 1 scancode mapping (`apps/macos/.../Media/MacKeycodeMapper.swift`), cross-platform PTY terminal (`kfr-core/src/extensions/terminal/pty.rs`), and directory/volume traversal (`kfr-core/src/extensions/file_transfer/browser.rs`) |
| **RustDesk Server (`hbbr`)** | `https://github.com/rustdesk/rustdesk-server` | `691a45e85` | AGPL-3.0 | Adapted relay token-bucket per-session rate limiting, idle/orphan session reclamation, and live session registry (`kfr-server/src/relay/guard.rs`) |
| **Snug** | `https://github.com/zephyr4123/snug` | `4547049` (`v2.8.0`) | MIT | Original macOS `CGVirtualDisplay` runtime Objective-C lookup pattern (including upstream MIT copyright notices) adapted via CrossDesk in `kfr-daemon/src/modules/virtual_display/macos_cg.rs` |
| **Osmium** | `https://github.com/OsmiumRemote/Osmium` | `9a80da0` | MIT | Reference for lean client ergonomics and foreground keyboard focus/hook handling |
| **Quinn** | `https://github.com/quinn-rs/quinn` | `7f61297` | MIT OR Apache-2.0 | QUIC transport with `runtime-tokio`, `rustls-aws-lc-rs`, BBR, and `DATAGRAM` |
| **libopus** | `https://gitlab.xiph.org/xiph/opus` | crate `audiopus_sys 0.2.2`（内置 libopus 源码，构建期由 CMake 编译） | BSD-3-Clause | 实时音频编码：48 kHz 立体声、10 ms 帧、`Application::LowDelay` 低延迟模式，供 `kfr-media-v1` 音频数据报使用 |
| **SDL3** | `https://github.com/libsdl-org/SDL` | crate `sdl3` | Zlib | Cross-platform windowing, raw relative mouse & gamepad input in native prototypes |

## P2P and Relay Dependencies

| Crate | Repository | Version and source commit | License | Use |
| --- | --- | --- | --- | --- |
| `axum` | `https://github.com/tokio-rs/axum` | 0.8.9, `c59208c` | MIT | WebSocket upgrades |
| `tokio-tungstenite` | `https://github.com/snapview/tokio-tungstenite` | 0.29.0, `7930ff2` | MIT | Async WebSocket client |
| `tungstenite` | `https://github.com/snapview/tungstenite-rs` | 0.29.0, `c292171` | MIT OR Apache-2.0 | WebSocket framing |
| `futures-util` | `https://github.com/rust-lang/futures-rs` | 0.3.34, `705e6b5` | MIT OR Apache-2.0 | Bidirectional WebSocket I/O |
| `hyper` | `https://github.com/hyperium/hyper` | 1.13.0, `5524776` | MIT | HTTP/1.1 upgrades on the TLS listener |
| `hyper-util` | `https://github.com/hyperium/hyper-util` | 0.1.21, `23a8689` | MIT | Tokio and Axum service adapters |
| `stun_codec` | `https://github.com/sile/stun_codec` | 0.4.0, `66a7a57` | MIT | RFC 5389 Binding messages |
| `bytecodec` | `https://github.com/sile/bytecodec` | 0.5.0, `0f5242f` | MIT | STUN codec I/O |
| `igd-next` | `https://github.com/dariusc93/rust-igd` | 0.18.0, `cc35165` | MIT | UPnP IGD mappings |
| `natpmp` | `https://github.com/fengyc/natpmp` | 0.5.0, `429a0ea` | MIT | NAT-PMP mappings |
| `netdev` | `https://github.com/shellrow/netdev` | 0.31.0, `969512c` | MIT | NAT-PMP gateway discovery |
| `if-addrs` | `https://github.com/messense/if-addrs` | 0.15.0, `3cdbc8b` | MIT OR BSD-3-Clause | Local interface candidates |
| `socket2` | `https://github.com/rust-lang/socket2` | 0.6.5, `239dd83` | MIT OR Apache-2.0 | Dual-stack UDP sockets |
| `boringtun` | `https://github.com/cloudflare/boringtun` | 0.7.1, `051c9d4` | BSD-3-Clause | In-process WireGuard Noise state machine |
| `etherparse` | `https://github.com/JulianSchmid/etherparse` | 0.19.1, `0c6134a` | MIT OR Apache-2.0 | IP packets for the WireGuard state machine |
| `aws-lc-rs` | `https://github.com/aws/aws-lc-rs` | 1.19.0, `5d496f8` | ISC AND (Apache-2.0 OR ISC) | Rustls provider for X25519MLKEM768 |
| `aws-lc-sys` | `https://github.com/aws/aws-lc-rs` | 0.47.0, `5d496f8` | ISC, Apache-2.0, BSD-3-Clause, MIT and MIT-0 as listed in the crate manifest | AWS-LC native bindings and bundled code |
| `ml-kem` | `https://github.com/RustCrypto/KEMs` | 0.3.7, `65955a2` | Apache-2.0 OR MIT | FIPS 203 ML-KEM-768 media key exchange |
| `hex` | `https://github.com/KokaKiwi/rust-hex` | 0.4.3, `b2b4370` | MIT OR Apache-2.0 | Key and ciphertext encoding |
| `spki` | `https://github.com/RustCrypto/formats/tree/master/spki` | 0.7.3, `15ea461` | Apache-2.0 OR MIT | DER encoding of the pinned host identity |
| `tracing` | `https://github.com/tokio-rs/tracing` | 0.1.44, `2d55f6f` | MIT | Transport diagnostics |

Resolved transitive dependency versions and registry checksums are recorded in `Cargo.lock`.

## Verification Before Release

Before cutting any public binary release:
1. Verify transitive Cargo crate licenses (`cargo deny check licenses` or equivalent).
2. Bundle full source offer / corresponding source links for AGPL-3.0, GPL-3.0, and LGPL-3.0 components.
3. Verify driver redistribution and code-signing provenance separately for any bundled Windows IDD virtual display driver.
