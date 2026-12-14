import SwiftUI

let table: [String: () -> Int] = ["one": { 1 }, "two": { 2 }] // ← R9
let numbers: [String: Int] = ["one": 1]

final class Model {
	var onChange: (() -> Void)? // ← R9
	let handler: (Int) -> Void // ← R9
	init(handler: @escaping (Int) -> Void) { self.handler = handler }
}

struct Row: View {
	let onTap: () -> Void
	var body: some View {
		AnyView(Text("row")) // ← R9
	}
	func erased() -> AnyView { AnyView(Text("x")) } // ← R9 R9
}

func reinterpret(_ value: Float) -> UInt32 {
	unsafeBitCast(value, to: UInt32.self) // ← R9
}
