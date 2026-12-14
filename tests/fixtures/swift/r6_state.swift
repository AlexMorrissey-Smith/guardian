import SwiftUI // ← R5

var counter = 0 // ← R6
let limit = 4
private var hidden = 1 // ← R6

final class Store {
	static var shared = Store() // ← R6
	static let empty = Store()
	var count = 0
}

struct CounterView: View {
	@State var count = 0 // ← R6
	@State private var other = 0
	@StateObject var model = Model() // ← R6
	var body: some View {
		Text("\(Store.shared.count)") // ← R6
			.onTapGesture { NSWorkspace.shared.open(URL(fileURLWithPath: "/")) }
	}
}

func loop(_ items: [Int]) { // ← S2
	for item in items {
		var total = item
		total += 1
	}
}
