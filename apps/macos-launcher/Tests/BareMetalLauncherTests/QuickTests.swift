import XCTest
@testable import BareMetalLauncher

final class QuickTests: XCTestCase {
    func testTextureMemoryUsesRuntimeDefaultAndMapsOverrides() throws {
        let legacy = Data(#"{"memory":"lean"}"#.utf8)
        var quick = try JSONDecoder().decode(QuickSettings.self, from: legacy)
        XCTAssertEqual(quick.textureMemory, .auto)
        XCTAssertNil(quick.switches(for: .rosetta)["BAREMETAL_METAL_TEXTURE_BUDGET_MB"])
        XCTAssertNil(quick.switches(for: .rosetta)["BAREMETAL_COLD_HEAP_EVICT"])

        quick.textureMemory = .gib6
        XCTAssertEqual(quick.switches(for: .rosetta)["BAREMETAL_METAL_TEXTURE_BUDGET_MB"], "6144")
        quick.textureMemory = .off
        XCTAssertEqual(quick.switches(for: .rosetta)["BAREMETAL_METAL_TEXTURE_BUDGET_MB"], "0")
    }

    func testAutomaticTextureMemoryUsesPhysicalRAMTiers() {
        for (ram, cap) in [(16, 2), (24, 3), (32, 4), (36, 6), (48, 6), (64, 8)] {
            XCTAssertEqual(QuickSettings.TextureMemory.automaticGiB(physicalMemory: UInt64(ram) << 30), cap)
        }
    }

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
