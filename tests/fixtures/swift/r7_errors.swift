import AppKit // ← R5

final class Loader { // ← S25
	@IBOutlet var view: NSView!
	var name: String! // ← R7

	func load(_ path: String, _ value: Any?) { // ← S2
		let data = try! read(path) // ← R7
		let number = value as! Int // ← R7
		let first = data.first! // ← R7
		do { try write(path) } catch { } // ← R7
		try? write(path) // ← R7
		_ = try? write(path) // ← R7
		let maybe = try? read(path)
		if let maybe, let first, number > 0 { print(maybe, first) } // ← S13
	}
}
