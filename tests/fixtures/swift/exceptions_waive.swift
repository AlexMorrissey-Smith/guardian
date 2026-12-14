import Foundation // ← R5

func run() { // ← S2
	// R2 exception: the event loop runs until the process receives SIGTERM.
	while true { break }
	let value = Int("1")! // R7 exception: a literal that always parses.
	_ = value
}
