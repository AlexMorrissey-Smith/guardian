import Foundation

/// A ring of events, bounded at setup.
struct Ring {
	private var events: [UInt32]
	private let capacity: Int

	init(capacity: Int) {
		precondition(capacity > 0)
		precondition(capacity <= 1 << 16)
		events = []
		events.reserveCapacity(capacity)
		self.capacity = capacity
	}

	mutating func push(_ event: UInt32) throws(RingError) {
		precondition(events.count <= capacity)
		guard events.count < capacity else { throw .full }
		events.append(event)
		assert(!events.isEmpty)
	}
}

enum RingError: Error {
	case full
}
