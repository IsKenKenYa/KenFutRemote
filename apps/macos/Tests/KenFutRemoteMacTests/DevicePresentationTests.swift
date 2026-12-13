// KenFutRemote macOS Native Shell Tests (AGPL-3.0-only)

import Testing
@testable import KenFutRemoteMac

struct DevicePresentationTests {
    @Test(arguments: ["Studio Mac", "★ Studio Mac"])
    func favoriteTitleKeepsTheWholeName(name: String) {
        let labels = DeviceGridLabels(device(name: name, favorite: true))
        #expect(labels.title == "Studio Mac")
        #expect(labels.subtitle == "104 397 098")
    }

    @Test
    func nonFavoriteTitleKeepsItsLiteralStar() {
        #expect(DeviceGridLabels(device(name: "★ Lab")).title == "★ Lab")
    }

    @Test(arguments: ["104397098", "104 397 098"])
    func idTitleUsesPlatformAsSubtitle(name: String) {
        let labels = DeviceGridLabels(device(name: name))
        #expect(labels.title == "104 397 098")
        #expect(labels.subtitle == "macOS")
    }

    @Test(arguments: [true, false])
    func gridStatusIsSeparateFromDeviceMetadata(online: Bool) {
        let labels = DeviceGridLabels(device(name: "Studio Mac", online: online))
        let status = online ? "在线" : "离线"
        #expect(labels.title == "Studio Mac")
        #expect(labels.subtitle == "104 397 098")
        #expect(labels.status == status)
        #expect(labels.accessibilityLabel == "Studio Mac，\(status)，ID 104 397 098")
    }

    @Test(arguments: ["0", "", "  "])
    func missingIdIsOmitted(id: String) {
        let item = device(id: id, name: id)
        let grid = DeviceGridLabels(item)
        let detail = DeviceDetailLabels(item, isRegistered: true, hasActiveSession: false)
        #expect(grid.title == "未命名设备")
        #expect(grid.subtitle == "macOS")
        #expect(grid.accessibilityLabel == "未命名设备，在线")
        #expect(detail.endpoint == nil)
    }

    @Test
    func detailShowsGroupedIdAndDeviceStatus() {
        let online = device(name: "Studio Mac")
        let offline = device(name: "Studio Mac", online: false)
        let available = DeviceDetailLabels(online, isRegistered: true, hasActiveSession: false)
        #expect(available.endpoint == "104 397 098")
        #expect(available.status == "加密就绪")
        #expect(DeviceDetailLabels(offline, isRegistered: true, hasActiveSession: false).status == "离线 · 已登记")
        #expect(DeviceDetailLabels(offline, isRegistered: true, hasActiveSession: true).status == "会话已打开")
    }

    @Test
    func detailKeepsDirectAddressAndHidesLocalIdentifier() {
        let direct = device(name: "Studio Mac", address: "127.0.0.1")
        let local = device(id: "local-this-mac", name: "Studio Mac")
        #expect(DeviceDetailLabels(direct, isRegistered: false, hasActiveSession: false).endpoint == "127.0.0.1")
        #expect(DeviceDetailLabels(local, isRegistered: false, hasActiveSession: false).endpoint == nil)
        #expect(DeviceGridLabels(local).subtitle == "macOS")
    }

    private func device(
        id: String = "104397098",
        name: String,
        online: Bool = true,
        favorite: Bool = false,
        address: String? = nil
    ) -> DeviceItem {
        DeviceItem(id: id, displayName: name, platform: .macos, isOnline: online,
                   route: .l1DirectUdp, observedAddress: address, favorite: favorite)
    }
}
