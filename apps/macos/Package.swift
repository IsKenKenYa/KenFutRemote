// swift-tools-version: 6.0
// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import PackageDescription

let package = Package(
    name: "KenFutRemoteMac",
    platforms: [
        .macOS(.v14)
    ],
    products: [
        .executable(
            name: "KenFutRemoteMac",
            targets: ["KenFutRemoteMac"]
        )
    ],
    dependencies: [
        // SwiftASN1（Apache-2.0）读取证书中的原始 SPKI。
        .package(url: "https://github.com/apple/swift-asn1.git", exact: "1.6.0"),
    ],
    targets: [
        .executableTarget(
            name: "KenFutRemoteMac",
            dependencies: [.product(name: "SwiftASN1", package: "swift-asn1")],
            path: "Sources/KenFutRemoteMac",
            swiftSettings: [
                .swiftLanguageMode(.v6)
            ]
        ),
        .testTarget(
            name: "KenFutRemoteMacTests",
            dependencies: ["KenFutRemoteMac"],
            path: "Tests/KenFutRemoteMacTests",
            swiftSettings: [
                .swiftLanguageMode(.v6)
            ]
        ),
    ]
)
