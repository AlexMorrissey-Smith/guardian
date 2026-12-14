import SwiftUI

struct Counter: View {
	@State private var count = 0
	@State private var items: [Int] = []
	var body: some View {
		count += 1 // ← R26
		Task { await refresh() } // ← R26
		print("drawing") // ← R26 S13
		VStack {
			Button("Add") { count += 1 }
			ForEach(items, id: \.self) { item in
				Text("\(item)")
			}
			Text("\(count)")
				.onChange(of: count) { items.append(count) }
		}
		.onAppear { Task { await refresh() } } // ← R24
		.task { await refresh() }
	}
	func refresh() async { count = 0 }
}

struct Bold: ViewModifier {
	@State private var shown = false
	func body(content: Content) -> some View {
		shown = true // ← R26
		return content.bold()
	}
}

struct Editor: View {
	@State private var draft = ""
	var body: some View {
		TextField("Name", text: Binding { draft } set: { draft = $0 })
	}
}

struct Palette: View {
	@State private var shown = false
	var body: some View {
		VStack {
			let _ = print("drawing") // ← R26 S13
			Catcher { shown = true }
			Row(title: "a") { value in shown = value }
		}
	}
}

struct Cell: View {
	let revision: Int
	var body: some View {
		_ = revision
		return Text("cell")
	}
}
