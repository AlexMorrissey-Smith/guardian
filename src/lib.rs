//! A small example that passes every check in AGENTS.md, with one test of each kind that R10
//! asks for: limits, invalid input, a seeded model test, and (in `tests/no_alloc.rs`) a runtime
//! check that nothing allocates after setup. Delete it once your own code is here.

use std::collections::VecDeque;
use std::fmt;

/// Nodes link to each other by `u16` index, so there can be at most 2^16 of them.
pub const NODE_COUNT_MAX: usize = 1024;
/// Bounds every queue; chosen so a full queue of events fits in 64 KiB.
pub const EVENT_COUNT_MAX: usize = 4096;
/// Bytes in an encoded event: a little-endian `u32` id, then one byte of kind.
pub const EVENT_SIZE: usize = 5;

// Relationships between the limits, checked when the crate compiles.
const _: () = {
    assert!(NODE_COUNT_MAX <= 1 << 16);
    assert!(EVENT_COUNT_MAX * size_of::<Event>() <= 64 * 1024);
    assert!(EVENT_SIZE == size_of::<u32>() + size_of::<u8>());
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    pub next: Option<u16>,
    pub value: u32,
}

/// Follows `next` links from `start`, and returns the index of the first node holding `target`.
pub fn find(nodes: &[Node], start: u16, target: u32) -> Option<u16> {
    assert!(nodes.len() <= NODE_COUNT_MAX);
    assert!(usize::from(start) < nodes.len());

    let mut cursor = Some(start);
    // A list of n nodes takes at most n hops, plus one pass to see the end.
    for _ in 0..=nodes.len() {
        let index = cursor?;
        assert!(usize::from(index) < nodes.len());
        let node = &nodes[usize::from(index)];
        if node.value == target {
            return Some(index);
        }
        cursor = node.next;
    }
    panic!("more hops than nodes: the list has a cycle");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Created,
    Updated,
    Deleted,
}

/// Kinds by their encoded byte.
const EVENT_KINDS: [EventKind; 3] = [EventKind::Created, EventKind::Updated, EventKind::Deleted];

impl EventKind {
    fn from_byte(byte: u8) -> Option<Self> {
        EVENT_KINDS.get(usize::from(byte)).copied()
    }

    fn to_byte(self) -> u8 {
        let byte = match self {
            EventKind::Created => 0,
            EventKind::Updated => 1,
            EventKind::Deleted => 2,
        };
        // The match and the table must agree, or encoding and decoding disagree.
        assert_eq!(EventKind::from_byte(byte), Some(self));
        byte
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub id: u32,
    pub kind: EventKind,
}

/// Every way decoding can fail. Callers see each case they must handle (R7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Truncated,
    InvalidKind(u8),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Truncated => write!(formatter, "event is shorter than {EVENT_SIZE} bytes"),
            DecodeError::InvalidKind(byte) => write!(formatter, "invalid event kind {byte}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Decodes untrusted bytes, so it returns errors rather than asserting (R5).
pub fn decode_event(bytes: &[u8]) -> Result<Event, DecodeError> {
    let Some((head, _)) = bytes.split_first_chunk::<EVENT_SIZE>() else {
        return Err(DecodeError::Truncated);
    };
    let [id_0, id_1, id_2, id_3, kind_byte] = *head;
    let kind = EventKind::from_byte(kind_byte).ok_or(DecodeError::InvalidKind(kind_byte))?;
    assert!(usize::from(kind_byte) < EVENT_KINDS.len());
    let event = Event {
        id: u32::from_le_bytes([id_0, id_1, id_2, id_3]),
        kind,
    };
    assert_eq!(event.kind.to_byte(), kind_byte);
    Ok(event)
}

pub fn encode_event(event: Event) -> [u8; EVENT_SIZE] {
    let [id_0, id_1, id_2, id_3] = event.id.to_le_bytes();
    let bytes = [id_0, id_1, id_2, id_3, event.kind.to_byte()];
    assert!(usize::from(bytes[EVENT_SIZE - 1]) < EVENT_KINDS.len());
    // A paired assertion: what we write must read back the same.
    assert_eq!(decode_event(&bytes), Ok(event));
    bytes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueFull;

impl fmt::Display for QueueFull {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "the queue is full")
    }
}

impl std::error::Error for QueueFull {}

/// A first-in, first-out queue that reserves every slot up front.
#[derive(Debug)]
pub struct Queue {
    events: VecDeque<Event>,
    event_count_limit: u32,
}

impl Queue {
    /// Reserves every slot now, so `push` never allocates (R3).
    pub fn new(event_count_limit: u32) -> Self {
        let queue = Self {
            events: VecDeque::with_capacity(to_usize(event_count_limit)),
            event_count_limit,
        };
        assert!(queue.limit() > 0);
        assert!(queue.limit() <= EVENT_COUNT_MAX);
        assert!(queue.events.capacity() >= queue.limit());
        queue
    }

    pub fn push(&mut self, event: Event) -> Result<(), QueueFull> {
        let count_before = self.events.len();
        assert!(count_before <= self.limit());
        if count_before == self.limit() {
            return Err(QueueFull);
        }
        // Within the capacity reserved in `new`, so this doesn't allocate.
        assert!(self.events.capacity() >= self.limit());
        self.events.push_back(event);
        assert_eq!(self.events.len(), count_before + 1);
        Ok(())
    }

    pub fn pop(&mut self) -> Option<Event> {
        let count_before = self.events.len();
        let event = self.events.pop_front();
        assert_eq!(event.is_some(), count_before > 0);
        assert_eq!(self.events.len(), count_before.saturating_sub(1));
        event
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    fn limit(&self) -> usize {
        to_usize(self.event_count_limit)
    }
}

fn to_usize(count: u32) -> usize {
    usize::try_from(count).expect("every supported target has at least 32-bit usize")
}

#[cfg(test)]
mod tests;
