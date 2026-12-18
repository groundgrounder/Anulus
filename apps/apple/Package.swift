// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "AnulusApple",
    platforms: [.macOS("26.0")],
    products: [.library(name: "AnulusCore", targets: ["AnulusCore"])],
    targets: [
        .systemLibrary(name: "AnulusFFI", path: "Generated/AnulusFFI"),
        .target(name: "AnulusCore", dependencies: ["AnulusFFI"], path: "Generated/AnulusCore"),
        .testTarget(name: "AnulusCoreTests", dependencies: ["AnulusCore"]),
    ]
)
