# Third-Party Open-Source Notices & License Compliance

KenFutRemote is licensed under the **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)**.

## License Compatibility & Combination Model

- **AGPL-3.0 + GPL-3.0 (GPLv3 §13 / AGPLv3 §13)**: Under Section 13 of both the GNU AGPLv3 and GNU GPLv3, works licensed under AGPL-3.0 (including `kfr-core` and `kfr-daemon`) may be legally combined with works licensed under GPL-3.0 (including adapted CrossDesk helpers). The combined work remains subject to AGPL-3.0 for network interaction, while the GPL-3.0 components retain their original GPL-3.0 terms and copyright notices.
- **AGPL-3.0 + LGPL-3.0**: LGPL-3.0 components may be combined into an AGPL-3.0 work (and redistributed under LGPL-3.0 / GPL-3.0 / AGPL-3.0 terms as applicable) while preserving upstream copyright and license notices.
- **Independent Host Process Boundary**: `Apollo` (GPL-3.0) is orchestrated as an independent executable package over local HTTPS management and GameStream interfaces rather than statically linked into `kfr-daemon`.
- **Clean-Room Design & Attribution**: Any files adapted or ported from third-party open-source repositories must retain their original upstream copyright headers and SPDX license identifiers.

## Upstream Open-Source Projects Referenced / Planned for Integration

| Project | Repository | Reference Commit | Upstream License | Role in KenFutRemote |
| --- | --- | --- | --- | --- |
| **Apollo** | `https://github.com/ClassicOldSong/Apollo` | `adc5c5a` | GPL-3.0 | Windows host capture, hardware encoding, SudoVDA virtual display, GameStream & OTP API (independent process) |
| **moonlight-common-c** | `https://github.com/moonlight-stream/moonlight-common-c` | `ff76040` | GPL-3.0 | Client-side RTSP, RTP/FEC, ENet control, and input protocol C library (linked via `kfr-client/native`) |
| **Artemis (`moonlight-android`)** | `https://github.com/ClassicOldSong/moonlight-android` | `c5cf27f` | GPL-3.0 | Mobile client reference for MediaCodec, virtual display negotiation, and Apollo OTP extensions |
| **CrossDesk** | `https://github.com/kunkundi/crossdesk` | `cc2ca42` | GPL-3.0-only | Ported & adapted: Windows Session 0 service desktop/SAS helpers (`kfr-daemon/src/modules/win_session/`), Windows IDD & macOS `CGVirtualDisplay` runtime virtual display controllers (`kfr-daemon/src/modules/virtual_display/{windows_idd,macos_cg}.rs`, macOS runtime lookup originally adapted from Snug 2.8.0 MIT), Windows privacy screen guard (`kfr-daemon/src/modules/privacy_screen/{controller,windows_backend}.rs`), and cross-platform lazy-materialization file clipboard (`kfr-core/src/extensions/clipboard/materializer.rs`) |
| **crossdesk-server** | `https://github.com/kunkundi/crossdesk-server` | `0212530` | LGPL-3.0 | Reference for lightweight signaling registration and relay session coordination |
| **MiniRTC** | `https://github.com/kunkundi/minirtc` | `eb20825` | LGPL-3.0 | Reference for transport metrics and cross-platform media pipeline modularity |
| **EasyTier** | `https://github.com/EasyTier/EasyTier` | `dbd665d` | LGPL-3.0 | Ported & adapted: STUN NAT type discovery and concurrent UDP hole punching loop (`kfr-core/src/extensions/p2p.rs`) |
| **RustDesk** | `https://github.com/rustdesk/rustdesk` | `e78e6ab` | AGPL-3.0 | Ported & adapted: Windows Session 0 `OpenInputDesktop`/`SetThreadDesktop`/`CreateProcessAsUserW`/`SendSAS` (`kfr-daemon/src/modules/win_session/`), IDD virtual display dynamic loader (`kfr-daemon/src/modules/virtual_display/windows_idd.rs`), Windows `WDA_EXCLUDEFROMCAPTURE` / Magnifier privacy screen (`kfr-daemon/src/modules/privacy_screen/{controller,windows_backend}.rs`), cross-platform PTY terminal (`kfr-core/src/extensions/terminal/pty.rs`), and directory/volume traversal (`kfr-core/src/extensions/file_transfer/browser.rs`) |
| **Snug** | `https://github.com/zephyr4123/snug` | `4547049` (`v2.8.0`) | MIT | Original macOS `CGVirtualDisplay` runtime Objective-C lookup pattern (including upstream MIT copyright notices and FreeDisplay attribution) adapted via CrossDesk in `kfr-daemon/src/modules/virtual_display/macos_cg.rs` |
| **Wolf** | `https://github.com/games-on-whales/wolf` | `10f286b` | MIT | Reference for Moonlight pairing flow and Unix socket host management on Linux |
| **Osmium** | `https://github.com/OsmiumRemote/Osmium` | `9a80da0` | MIT | Reference for native relative mouse capture (SDL3) and lean client ergonomics |
| **Quinn** | `https://github.com/quinn-rs/quinn` | `7f61297` | MIT OR Apache-2.0 | Pure-Rust QUIC transport (`runtime-tokio`, `rustls-ring`, BBR, `DATAGRAM`) |
| **libopus** | `https://gitlab.xiph.org/xiph/opus` | crate `audiopus_sys 0.2.2`（内置 libopus 源码，构建期由 CMake 编译） | BSD-3-Clause | 实时音频编码：48 kHz 立体声、10 ms 帧、限制低延迟模式，供 `kfr-media-v1` 音频数据报使用 |
| **SDL3** | `https://github.com/libsdl-org/SDL` | crate `sdl3` | Zlib | Cross-platform windowing, raw relative mouse & gamepad input in native prototypes |

## Verification Before Release

Before cutting any public binary release:
1. Verify transitive Cargo crate licenses (`cargo deny check licenses` or equivalent).
2. Bundle full source offer / corresponding source links for AGPL-3.0, GPL-3.0, and LGPL-3.0 components.
3. Verify driver redistribution and code-signing provenance separately for any bundled virtual display driver (e.g., SudoVDA).
