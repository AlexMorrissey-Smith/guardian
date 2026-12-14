import Foundation // ← R5

enum LoadError: Error {
	case missing
	case unused // ← S17
}

enum Direction { case up, down, left }

final class Cache {
	var size = 0
	func load(_ direction: Direction, _ flag: Bool, path: String) throws -> Int { // ← R15 S2
		if !(path.isEmpty) { return 0 } // ← S3
		if size > 3 { return 1 } else if size > 2 { return 2 } else if size > 1 { return 3 } // ← S4
		switch direction {
		case .up: return 1
		default: return 0 // ← S16
		}
	}
	func shrink() throws {
		self.size = 0
		throw LoadError.missing // ← S18
	}
	func later() {
		DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { } // ← S24
	}
}
