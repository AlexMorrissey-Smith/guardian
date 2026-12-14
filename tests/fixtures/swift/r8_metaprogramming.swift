import Foundation // ← R5

@resultBuilder // ← R8
enum ListBuilder {
	static func buildBlock(_ parts: Int...) -> [Int] { parts }
}

@propertyWrapper // ← R8
struct Clamped {
	var wrappedValue: Int
}

@freestanding(expression) // ← R8
macro stringify(_ value: Int) -> String = #externalMacro(module: "M", type: "S")

func dispatch(_ target: NSObject) { // ← S2
	let selector = NSSelectorFromString("run") // ← R8
	let mirror = Mirror(reflecting: target) // ← R8
	target.perform(selector)
	_ = mirror
}
