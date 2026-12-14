import Foundation // ← R5

func spin(_ limit: Int) { // ← S2
	while true { break } // ← R2
	repeat { } while true // ← R2
	for _ in 0..<limit { }
	var left = limit
	while left > 0 { left -= 1 }
}

final class Ticker {
	func start() {
		_ = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in } // ← R2
		_ = Timer.scheduledTimer(withTimeInterval: 1, repeats: false) { _ in }
	}
}
