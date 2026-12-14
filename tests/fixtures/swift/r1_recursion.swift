func countdown(_ n: Int) -> Int { // ← R1
	if n == 0 { return 0 }
	return countdown(n - 1)
}

func ping(_ n: Int) -> Int { n > 0 ? pong(n - 1) : 0 } // ← R1
func pong(_ n: Int) -> Int { n > 0 ? ping(n - 1) : 0 } // ← R1

struct Walker {
	func walk(_ depth: Int) -> Int { // ← R1
		depth > 0 ? self.walk(depth - 1) : 0
	}
	func visit(_ depth: Int) -> Int { // ← R1
		depth > 0 ? visit(depth - 1) : 0
	}
	func countdown() -> Int { 1 }
	func calls() -> Int { countdown() }
}

final class Watcher {
	func watch() {
		start { [weak self] in self?.reload() }
	}
	func reload() { watch() }
	func start(_ body: @escaping () -> Void) {}
	func read() {
		func read(_ key: String) {}
		read("a")
	}
}

enum Layout {
	static func build(_ items: [Int], along axis: Int) -> Int { build(items.count) }
	static func build(_ count: Int) -> Int { count }
	static func config() -> [Int] {
		var config = [1]
		config[0] = 2
		return config
	}
	static func tile(_ n: Int, gap: Int = 0) -> Int { // ← R1
		n > 0 ? tile(n - 1) : gap
	}
}

struct Tiler {
	func tile(_ id: Int, with gap: Int) { tile([id], with: gap) }
	func tile(_ ids: [Int], with gap: Int) {}
}
