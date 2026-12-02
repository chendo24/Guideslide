// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "GuideSlide",
    platforms: [
        .macOS(.v14)
    ],
    products: [
        .executable(name: "GuideSlide", targets: ["GuideSlideApp"])
    ],
    targets: [
        .systemLibrary(
            name: "CGuideSlide",
            path: "Sources/CGuideSlide"
        ),
        .executableTarget(
            name: "GuideSlideApp",
            dependencies: ["CGuideSlide"],
            path: "Sources/GuideSlideApp",
            linkerSettings: [
                .linkedLibrary("guideslide_core"),
                .linkedLibrary("iconv"),
                .linkedFramework("Metal"),
                .linkedFramework("MetalPerformanceShaders"),
                .linkedFramework("Accelerate"),
                .linkedFramework("ScreenCaptureKit"),
                .linkedFramework("Vision"),
                .linkedFramework("AVFoundation"),
                .linkedFramework("CoreMedia"),
                .linkedFramework("CoreVideo"),
                .linkedFramework("CoreGraphics"),
                .linkedFramework("CoreFoundation"),
                .linkedFramework("ApplicationServices"),
                .linkedFramework("AppKit"),
                .linkedFramework("SwiftUI"),
                .linkedFramework("UniformTypeIdentifiers"),
                .linkedFramework("Security"),
                .linkedFramework("SystemConfiguration"),
                .linkedFramework("Foundation")
            ]
        )
    ]
)
