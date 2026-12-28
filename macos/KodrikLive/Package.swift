// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "KodrikLive",
    platforms: [.macOS(.v14)],
    targets: [
        .executableTarget(name: "KodrikLive", dependencies: ["WebRTC"], path: "Sources"),
        .binaryTarget(
            name: "WebRTC",
            url: "https://github.com/stasel/WebRTC/releases/download/159.0.0/WebRTC-M159.xcframework.zip",
            checksum: "34c3be7fbb40818e1f56215d58998811771692c8324d4583a1237ecc6fbaffa7"
        )
    ]
)
