import SwiftUI // ← R5

struct Summary: View {
	let total: Int
	var body: some View { Text("\(total)") }
}

struct Totals { // ← S25
	func sum(_ values: [Int]) -> Int { // ← S2
		var total = 0
		for value in values {
			total += value
		}
		return total
	}
}
