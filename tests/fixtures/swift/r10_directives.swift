// swift-format-ignore-file // ← R10 R5
func a() -> Int { // ← S2
	// swift-format-ignore // ← R10
	let x = 1
	// swift-format-ignore: NeverForceUnwrap // ← R10
	let y = 2
	// swift-format-ignore: NeverForceUnwrap -- R7 exception: the bundle always has it.
	let z = 3
	return x + y + z
}
