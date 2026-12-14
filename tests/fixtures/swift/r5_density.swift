// ← R5
func checked(_ a: Int, plus b: Int) -> Int {
	precondition(a > 0)
	precondition(b > 0)
	let sum = a + b
	assert(sum > a)
	return sum
}

func unchecked(_ a: Int, plus b: Int) -> Int { // ← S2
	let sum = a + b
	let doubled = sum * 2
	let tripled = sum * 3
	let total = doubled + tripled
	return total
}

func unchecked2(_ a: Int, plus b: Int) -> Int { // ← S2
	let sum = a + b
	let doubled = sum * 2
	let tripled = sum * 3
	let total = doubled + tripled
	return total
}

func short(_ a: Int) -> Int { a + 1 }
