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
    targets: [
        .executableTarget(
            name: "KenFutRemoteMac",
            path: "Sources/KenFutRemoteMac",
            resources: [
                .copy("Resources/Brands")
            ],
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
