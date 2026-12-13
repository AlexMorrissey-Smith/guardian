//! R3 at runtime: once `Queue::new` has run, pushing and popping allocate nothing. A counting
//! global allocator sees every allocation in this binary. It runs without the test harness
//! (`harness = false` in Cargo.toml), so no other thread allocates while it counts.
//!
//! R6 exception: a global allocator is global by nature; only this file reads the count.
//! R9 exception: `GlobalAlloc` works in raw pointers; this one only forwards to `System`.

#![expect(
    unsafe_code,
    reason = "R9 exception: GlobalAlloc is unsafe; it forwards to System"
)]

use rust_guardrails::{Event, EventKind, Queue};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};

static ALLOCATION_COUNT: AtomicU64 = AtomicU64::new(0);

struct CountingAllocator;

// SAFETY: every call forwards to `System` with the caller's arguments unchanged.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATION_COUNT.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract, which `System` shares.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: `pointer` came from `alloc` above, which got it from `System`.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn main() {
    let event = Event {
        id: 7,
        kind: EventKind::Created,
    };
    let mut queue = Queue::new(64);
    let count_before = ALLOCATION_COUNT.load(Ordering::Relaxed);
    for _ in 0..1_000 {
        for _ in 0..64 {
            assert_eq!(queue.push(event), Ok(()));
        }
        assert!(queue.push(event).is_err());
        for _ in 0..64 {
            assert_eq!(queue.pop(), Some(event));
        }
        assert!(queue.is_empty());
    }
    let count_after = ALLOCATION_COUNT.load(Ordering::Relaxed);
    assert_eq!(count_after, count_before, "the queue allocated after setup");
}
