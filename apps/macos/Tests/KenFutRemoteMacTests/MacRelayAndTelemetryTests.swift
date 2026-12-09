// KenFutRemote macOS Native Shell Tests (AGPL-3.0-only)
// 校验媒体状态在中文和英文界面中均有对应说明。

import Testing
@testable import KenFutRemoteMac

struct MacRelayAndTelemetryTests {
    @Test func allKnownStatusCodesHaveChineseAndEnglishMappings() {
        for code in MediaStatusMapper.allKnownCodes {
            let zh = MediaStatusMapper.localizedMessage(for: code, language: "zh-CN")
            let en = MediaStatusMapper.localizedMessage(for: code, language: "en-US")
            #expect(zh != code && !zh.isEmpty, "Missing zh-CN mapping for \(code)")
            #expect(en != code && !en.isEmpty, "Missing en-US mapping for \(code)")
        }
    }
}
