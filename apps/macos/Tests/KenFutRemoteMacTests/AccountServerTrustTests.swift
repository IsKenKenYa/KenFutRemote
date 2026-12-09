import Foundation
import XCTest
@testable import KenFutRemoteMac

final class AccountServerTrustTests: XCTestCase {
    private let fingerprint = "0ef54beb48461d6d518deea71e00fb773570b4459692da78ab998238bb1e3527"

    func testPinIsNormalizedAndKeptOutOfRequestURL() throws {
        let separated = fingerprint.uppercased().prefix(2) + ":" + fingerprint.uppercased().dropFirst(2)
        let server = try AccountServerURL("https://192.0.2.10:4432/base?pin=%20SHA256:\(separated)%20&other=1")
        XCTAssertEqual(server.pin, fingerprint)
        XCTAssertEqual(server.url.absoluteString, "https://192.0.2.10:4432/base?other=1")
        XCTAssertEqual(server.authority, "192.0.2.10:4432")
        for invalid in ["?pin=", "?pin", "?pin=abcd", "?pin=\(fingerprint)&pin=\(fingerprint)"] {
            XCTAssertThrowsError(try AccountServerURL("https://example.test\(invalid)"))
        }
        XCTAssertThrowsError(try AccountServerURL("http://127.0.0.1?pin=\(fingerprint)"))
    }

    func testFingerprintMatchesOpenSSLAndReportsMismatches() throws {
        let certificate = try XCTUnwrap(Data(base64Encoded: """
            MIIBezCCASGgAwIBAgIUKS7u1ytXNui2SJ2L4oNdcOSJ8R4wCgYIKoZIzj0EAwIw
            FzEVMBMGA1UEAwwMZXhhbXBsZS50ZXN0MB4XDTI2MTIwOTA2MDkzMloXDTM2MTIw
            NjA2MDkzMlowFzEVMBMGA1UEAwwMZXhhbXBsZS50ZXN0MFkwEwYHKoZIzj0CAQYI
            KoZIzj0DAQcDQgAEzP4FCiIqvFwbTNl9NET7nt7nswvm2wRov0xrN9mtW11nJeNb
            sVnDcfuW2pgKaJR/NQvcvtqec0d7IUcwOwBx4KNLMEkwHQYDVR0OBBYEFPnIipLv
            piPFIN22lql0SieSA/4iMA8GA1UdEwEB/wQFMAMBAf8wFwYDVR0RBBAwDoIMZXhh
            bXBsZS50ZXN0MAoGCCqGSM49BAMCA0gAMEUCIHz6RuQQtZtNcSxkRtRonvBXNHzS
            9YvLWI0eOgqTX810AiEA7x8ef5lkLBbg9T/KTRTmkzc/5B9aQE0MpAXMcoE4HSU=
            """, options: .ignoreUnknownCharacters))
        let digest = try AccountServerTrust.fingerprint(certificateDER: certificate)
        XCTAssertEqual(digest, fingerprint)
        XCTAssertNoThrow(try AccountServerTrust.match(expected: fingerprint, actual: digest))
        XCTAssertThrowsError(try AccountServerTrust.match(expected: String(repeating: "a", count: 64), actual: digest)) { error in
            XCTAssertTrue(error.localizedDescription.contains("aaaaaaaaaaaaaaaa"))
            XCTAssertTrue(error.localizedDescription.contains(String(digest.prefix(16))))
        }
    }

    func testFirstUseAnchorsAndRejectsAChangedFingerprint() throws {
        let pin = try AccountServerTrust.pinToEnroll(stored: nil, received: fingerprint)
        XCTAssertEqual(pin, fingerprint)
        XCTAssertNil(try AccountServerTrust.pinToEnroll(stored: pin, received: fingerprint))
        XCTAssertThrowsError(try AccountServerTrust.pinToEnroll(stored: pin, received: String(repeating: "b", count: 64)))
    }
}
