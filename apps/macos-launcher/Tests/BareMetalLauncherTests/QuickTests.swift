import XCTest
@testable import BareMetalLauncher

final class QuickTests: XCTestCase {
    func testLaunchExplicitlyDisablesHUDAndHonorsOverrides() {
        var data = SettingsData()
        XCTAssertEqual(data.launchSwitches["BAREMETAL_STATS_HUD"], "0")

        data.quick.hud = true
        XCTAssertEqual(data.launchSwitches["BAREMETAL_STATS_HUD"], "1")

        data.switchValues["BAREMETAL_STATS_HUD"] = "0"
        XCTAssertEqual(data.launchSwitches["BAREMETAL_STATS_HUD"], "0")
    }

    func testAutomaticConsoleResolvesToAnExplicitProfileForTheMac() {
        let gib: UInt64 = 1 << 30
        XCTAssertEqual(ConsoleModel.automatic.resolved(physicalMemory: 24 * gib), .seriesS)
        XCTAssertEqual(ConsoleModel.automatic.resolved(physicalMemory: 25 * gib - 1), .seriesS)
        XCTAssertEqual(ConsoleModel.automatic.resolved(physicalMemory: 25 * gib), .seriesX)
        XCTAssertEqual(ConsoleModel.seriesX.resolved(physicalMemory: 16 * gib), .seriesX)
        XCTAssertEqual(ConsoleModel.seriesS.resolved(physicalMemory: 64 * gib), .seriesS)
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
