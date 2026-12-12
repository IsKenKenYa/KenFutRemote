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
        .package(url: "https://github.com/migueldeicaza/SwiftTerm.git", exact: "1.11.2")
    ],
    targets: [
        .executableTarget(
            name: "KenFutRemoteMac",
            dependencies: [.product(name: "SwiftTerm", package: "SwiftTerm")],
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
            dependencies: ["KenFutRemoteMac", .product(name: "SwiftTerm", package: "SwiftTerm")],
            path: "Tests/KenFutRemoteMacTests",
            swiftSettings: [
                .swiftLanguageMode(.v6)
            ]
        ),
    ]
)
