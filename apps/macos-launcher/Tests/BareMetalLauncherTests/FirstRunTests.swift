import XCTest
@testable import BareMetalLauncher

final class FirstRunTests: XCTestCase {
    @MainActor
    func testDemoStartsLockedAndOnlyUnlocksAfterSelectingAFile() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: directory) }
        try FileManager.default.createDirectory(
            at: directory.appendingPathComponent("folder.exe"), withIntermediateDirectories: false
        )
        let model = AppModel(firstRunDemo: true)
        XCTAssertTrue(model.needsGameFolder)
        model.launch()
        XCTAssertFalse(model.demoSetupComplete)

        await model.selectGameFolder(directory)
        XCTAssertTrue(model.needsGameFolder)
        XCTAssertNotNil(model.gameFolderMessage)
        XCTAssertNil(model.settings.data.gameFolder)

        try Data().write(to: directory.appendingPathComponent("Demo.EXE"))
        await model.selectGameFolder(directory)
        XCTAssertFalse(model.needsGameFolder)
        XCTAssertNil(model.gameFolderMessage)
        XCTAssertEqual(model.settings.data.gameFolder, directory.path)
        XCTAssertFalse(model.demoSetupComplete)
        model.launch()
        XCTAssertTrue(model.demoSetupComplete)
        XCTAssertTrue(AppModel(firstRunDemo: true).needsGameFolder)

        let savedFolder = AppModel(settings: model.settings)
        await savedFolder.checkGameFolder()
        XCTAssertFalse(savedFolder.needsGameFolder)

        await savedFolder.selectGameFolder(directory.appendingPathComponent("folder.exe"))
        XCTAssertNotNil(savedFolder.gameFolderMessage)
        XCTAssertEqual(savedFolder.settings.data.gameFolder, directory.path)
        XCTAssertFalse(savedFolder.needsGameFolder)
    }
}
