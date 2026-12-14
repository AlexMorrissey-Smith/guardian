// R3 at run time: once setup has run, the hot path's memory doesn't grow.
//
// The hot path runs once to warm caches, then again between two readings of the heap, and
// what it left behind is compared. Other tests running at the same time allocate too, so
// keep this one in a target of its own if the noise shows.

#if canImport(Darwin)
	import Darwin
	import PROJECT_NAMEKit
	import Testing

	@Test func theHotPathDoesNotGrow() {
		// Bytes the runtime itself may hold on to between two readings.
		let noiseBytesMax = 64 * 1024
		// Setup: build everything the hot path needs, here.
		// The hot path: call each one below, at its limits, once to warm up and once counted.
		#expect(run() == 0)
		let before = mstats().bytes_used
		#expect(run() == 0)
		let grown = mstats().bytes_used - before
		#expect(grown <= noiseBytesMax, "the hot path grew by \(grown) bytes")
	}
#endif
