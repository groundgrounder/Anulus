// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "Anulus",
    platforms: [.macOS("26.0")],
    products: [
        .library(name: "AnulusUI", targets: ["AnulusUI"]),
        .executable(name: "Anulus", targets: ["Anulus"]),
    ],
    dependencies: [
        .package(path: "../apple"),
    ],
    targets: [
        .target(
            name: "AnulusUI",
            dependencies: [
                .product(name: "AnulusCore", package: "apple"),
            ],
            path: "Sources/AnulusUI"
        ),
        .executableTarget(
            name: "Anulus",
            dependencies: [
                "AnulusUI",
                .product(name: "AnulusCore", package: "apple"),
            ],
            path: "Sources/Anulus"
        ),
        .testTarget(
            name: "AnulusTests",
            dependencies: [
                "AnulusUI",
                .product(name: "AnulusCore", package: "apple"),
            ],
            path: "Tests/AnulusTests"
        ),
    ]
)
