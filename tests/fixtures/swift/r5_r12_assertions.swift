func validate(_ items: [Int], _ limit: Int) {
	precondition(items.count < limit && limit > 0) // ← R12
	precondition(true) // ← R5
	assert(limit == limit) // ← R5
	assert(items.count >= 0) // ← R5
	precondition(limit > 0 || true) // ← R5
	precondition(items.allSatisfy { $0 > 0 && $0 < limit })
	precondition(limit > 0)
}

func later() -> Int {
	fatalError("TODO: write this") // ← R20
}

func never() -> Int {
	fatalError("the caller checked the index; this branch can't run")
}
