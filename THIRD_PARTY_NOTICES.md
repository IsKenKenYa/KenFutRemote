# Third-Party Open-Source Notices

KenFutRemote is licensed under the GNU Affero General Public License v3.0 (`AGPL-3.0-only`). Imported source retains upstream copyright and license notices.

## RustDesk engine

`engine/rustdesk/` vendors RustDesk v1.5.3 from `https://github.com/rustdesk/rustdesk` at commit `e78e6ab0eeff817f3d429bb238ca72c8975c8210` (`AGPL-3.0-only`). See [`engine/rustdesk/LICENCE`](engine/rustdesk/LICENCE).

The bundled libraries come from that checkout and its pinned `hbb_common` submodule.

| Library | Source and license | Use |
| --- | --- | --- |
| `hbb_common` | `https://github.com/rustdesk/hbb_common` at `4aa4ed26519b15ede45ca3fa5b955c687b4cd3ae`, distributed with the RustDesk engine | Shared configuration, protocol messages and transport |
| `scrap` | RustDesk `libs/scrap`, MIT | Screen capture and video codecs |
| `enigo` | RustDesk `libs/enigo`, MIT. See [`LICENSE`](engine/rustdesk/libs/enigo/LICENSE). | Keyboard and mouse input |
| `clipboard` | RustDesk `libs/clipboard`, distributed under the engine license | Clipboard synchronization |
| `virtual_display` | RustDesk `libs/virtual_display`, distributed under the engine license | Virtual display support |
| `base` | RustDesk `libs/base`, distributed under the engine license | Shared engine types and configuration |
| `portable` | RustDesk `libs/portable`, distributed under the engine license | Windows portable service support |

Rust dependencies are pinned in `engine/rustdesk/Cargo.lock`. Native vcpkg dependencies are declared in `engine/rustdesk/vcpkg.json`.

The unified `kfrs` server implements the rendezvous protobuf subset, TCP frame format, address encoding, signed `IdPk`, and TCP key exchange from these vendored RustDesk and `hbb_common` revisions.

## Other upstream projects

| Project | Repository | Reference | Upstream license | Use |
| --- | --- | --- | --- | --- |
| **RustDesk** | `https://github.com/rustdesk/rustdesk` | `e78e6ab` | AGPL-3.0-only | Windows foreground keyboard hook (`apps/windows/Views/Win32KeyboardHook.cs`) and macOS Carbon key mapping (`apps/macos/.../Media/MacKeycodeMapper.swift`) |
| **RustDesk Server** | `https://github.com/rustdesk/rustdesk-server` | `rustdesk/rustdesk-server:latest` | AGPL-3.0-only | Self-hosted ID server (`hbbs`) and relay (`hbbr`) |
| **RustDesk API** | `https://github.com/lejianwen/rustdesk-api` | `lejianwen/rustdesk-api:latest` | MIT | Self-hosted API and web client |
| **CrossDesk** | `https://github.com/kunkundi/crossdesk` | `cc2ca42` | GPL-3.0-only | OS-native file clipboard offers (`apps/macos/.../Host/MacFileClipboardOffer.swift` from `clipboard_file_offer.mm`, `apps/windows/Media/WindowsFileClipboardOffer.cs` from `clipboard_file_offer.cpp`) |
| **crossdesk-server** | `https://github.com/kunkundi/crossdesk-server` | `0212530` | LGPL-3.0 | Reference for lightweight signaling registration and relay session coordination |
| **MiniRTC** | `https://github.com/kunkundi/minirtc` | `eb20825` | LGPL-3.0 | Reference for transport metrics and cross-platform media pipeline modularity |
| **EasyTier** | `https://github.com/EasyTier/EasyTier` | `v2.6.4` (`8428a89d2dabc94c97d370ec607c6ca142473626`) | LGPL-3.0 | Optional no-TUN sidecar from the official release, downloaded in Settings or distributed with the app |
| **Apollo** | `https://github.com/ClassicOldSong/Apollo` | `adc5c5a0bd80831ce495434bb16aee2cd4175fb8` | GPL-3.0 | Optional host sidecar with `/api/login` and cookie-authenticated `/api/pin` |
| **Sunshine** | `https://github.com/LizardByte/Sunshine` | `v2026.914.233613` (`63d35f702ee9e362e43263742981836ec0710384`) | GPL-3.0 | Optional GameStream host, downloaded in Settings or distributed with the app |
| **zip** | `https://github.com/zip-rs/zip2` | `2.4.2` | MIT | Extracts verified ZIP component releases |
| **moonlight-common-c** | `https://github.com/moonlight-stream/moonlight-common-c` | `ff760406382ab819c1d371e954ac6a3de4f9984a` | GPL-3.0 | Compiled GameStream pairing, RTSP, video and input. KenFutRemote adapts RTSP for local port forwarding and cancellation, exposes termination state, and suppresses startup mouse movement for view-only sessions. |
| **ENet** | `https://github.com/cgutman/enet` | `dc2b340ad5014bdda041b331a118410569475e04` | MIT | Moonlight's vendored reliable UDP transport |
| **nanors** | `https://github.com/sleepybishop/nanors` | `a9b1636f9c98dbfdd0daeaf6982ccd24d1c30f29` | MIT | Moonlight's vendored Reed–Solomon FEC |
| **OpenSSL 3** | `https://github.com/openssl/openssl` | Platform OpenSSL development library | Apache-2.0 | GameStream cryptography and client identity |
| **Expat** | `https://github.com/libexpat/libexpat` | Platform development library or Windows vcpkg manifest | MIT | GameStream pairing XML parser in moonlight-common-c |
| **Osmium** | `https://github.com/OsmiumRemote/Osmium` | `9a80da0` | MIT | Reference for lean client ergonomics and foreground keyboard focus/hook handling |
| **SwiftTerm** | `https://github.com/migueldeicaza/SwiftTerm` | `v1.11.2` (`b1262db5b6bea699a8260a8c66999436c508ca56`) | [MIT](https://github.com/migueldeicaza/SwiftTerm/blob/v1.11.2/LICENSE) | Native macOS VT100/xterm remote terminal emulation (`apps/macos/Sources/KenFutRemoteMac/Views/TerminalSessionView.swift`) |
| **libopus** | `https://gitlab.xiph.org/xiph/opus` | vcpkg manifest or Homebrew bottle | BSD-3-Clause | RustDesk audio codec |
| **SDL3** | `https://github.com/libsdl-org/SDL` | crate `sdl3` | Zlib | Cross-platform windowing, raw relative mouse and gamepad input in native prototypes |
| **Font Awesome Free 6 (Brands)** | `https://github.com/FortAwesome/Font-Awesome` | v6 (`fa6-brands` via Iconify) | CC BY 4.0 | Brand logos (`assets/icons/brands/{apple,windows,linux,android}.svg`) |
| **Simple Icons** | `https://github.com/simple-icons/simple-icons` | `harmonyos` | CC0-1.0 | HarmonyOS brand logo (`assets/icons/brands/harmonyos.svg`) |
| **Art Design Pro** | `https://github.com/Daymychen/art-design-pro` | `main` | MIT | Web admin dashboard scaffold and layout (`web-admin/`) |
| **tokio-tungstenite** | `https://github.com/rustdesk-org/tokio-tungstenite` | `c241b11b03de4881faf1ecd2fe6e867c92f3013b` | MIT | Bridge WebSocket signaling over Rustls |
| **if-addrs** | `https://github.com/messense/if-addrs` | `3cdbc8b7cfc70a328102bd8b1efdd3408c5d75b2` | MIT OR BSD-3-Clause | Local media candidate enumeration |
| **socket2** | `https://github.com/rust-lang/socket2` | `4104b6ab46442f9de31bb8452b2d78143b0cb3ee` | MIT OR Apache-2.0 | Dual-stack media UDP sockets and socket buffers |
| **stun_codec** | `https://github.com/sile/stun_codec` | `0f05f42dbd513851e98f0bcd44942c5c9787b45a` | MIT | STUN address discovery and binding responses |
| **bytecodec** | `https://github.com/sile/bytecodec` | `6f71222f535118571160bd2695e323bec78fd158` | MIT | Encoding and decoding STUN messages |
| **ClawTank** | `https://github.com/HMAKT99/ClawTank` | `73a8a2d` | Apache-2.0 | Reference for macOS `CGVirtualDisplay` virtual display lifecycle and HiDPI sizing (`apps/macos/Sources/CGVirtualDisplayShim/`, `apps/macos/Sources/KenFutRemoteMac/Host/MacVirtualDisplayController.swift`) |
| **DeskPad** | `https://github.com/Stengo/DeskPad` | `main` | MIT | Reference for private `CGVirtualDisplay` Objective-C interface declarations (`apps/macos/Sources/CGVirtualDisplayShim/include/CGVirtualDisplay.h`) |

On Windows, component installation includes `Packet.dll` from the same verified EasyTier release archive. EasyTier loads this companion file at startup. The pinned upstream releases and their checksums are recorded in `config/kfr-assembly-releases.tsv`.

## Verification before release

1. Verify transitive Cargo crate licenses (`cargo deny check licenses` or equivalent).
2. Provide corresponding source for components under the AGPL-3.0, GPL-3.0 and LGPL-3.0. GPL-3.0 components retain their terms when combined under GPLv3 §13 and AGPLv3 §13.
3. Verify redistribution and code-signing provenance separately for any bundled Windows IDD driver.
