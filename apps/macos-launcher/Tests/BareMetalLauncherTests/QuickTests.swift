import XCTest
@testable import BareMetalLauncher

final class QuickTests: XCTestCase {
    func testPerformanceSelectsTheBuiltInUpscalerOnRosetta() {
        var quick = QuickSettings()
        quick.quality = .performance

        XCTAssertEqual(quick.switches(for: .rosetta), [
            "BAREMETAL_OUTPUT": "1280x720",
            "BAREMETAL_RENDER_SCALE": "1.0",
            "BAREMETAL_UPSCALER": "6"
        ])
        XCTAssertNil(quick.switches(for: .arm64)["BAREMETAL_UPSCALER"])

        for quality in QuickSettings.Quality.allCases where quality != .performance {
            quick.quality = quality
            XCTAssertNil(quick.switches(for: .rosetta)["BAREMETAL_UPSCALER"])
        }
    }
}

final class ConsoleModelTests: XCTestCase {
    func testSeriesXAvailabilityUsesPhysicalMemoryAndExactOverride() {
        let gib: UInt64 = 1 << 30
        XCTAssertTrue(ConsoleModel.seriesXUnavailable(physicalMemory: 18 * gib, override: nil))
        XCTAssertTrue(ConsoleModel.seriesXUnavailable(physicalMemory: 18 * gib, override: "true"))
        XCTAssertFalse(ConsoleModel.seriesXUnavailable(physicalMemory: 18 * gib, override: "1"))
        XCTAssertFalse(ConsoleModel.seriesXUnavailable(physicalMemory: 24 * gib, override: nil))
    }

    func testLauncherLetsCurrentRuntimeResolveTheProfileAndProtectsLegacyBuilds() {
        XCTAssertEqual(ConsoleModel.automatic.launchArgument(supportsMemoryPolicy: true, seriesXUnavailable: true), "automatic")
        XCTAssertEqual(ConsoleModel.seriesX.launchArgument(supportsMemoryPolicy: true, seriesXUnavailable: true), "series-x")
        XCTAssertEqual(ConsoleModel.seriesX.launchArgument(supportsMemoryPolicy: false, seriesXUnavailable: true), "series-s")
        XCTAssertEqual(ConsoleModel.seriesX.launchArgument(supportsMemoryPolicy: false, seriesXUnavailable: false), "series-x")
        XCTAssertNil(ConsoleModel.automatic.launchArgument(supportsMemoryPolicy: false, seriesXUnavailable: false))
    }
}
