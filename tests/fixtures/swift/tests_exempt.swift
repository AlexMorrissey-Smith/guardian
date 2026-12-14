import Testing
import XCTest

@Test func doubles() {
	let value = Int("2")!
	let data = try! JSONEncoder().encode(value)
	print(data)
	#expect(value == 2)
}

final class LoaderTests: XCTestCase {
	func testLoad() throws {
		let value = Int("3")!
		print(value)
		XCTAssertEqual(value, 3)
	}
}
