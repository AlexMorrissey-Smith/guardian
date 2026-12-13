//! One test of each kind AGENTS.md asks for (R10). Each test says what it checks and how.

use super::*;

fn chain(node_count: usize) -> Vec<Node> {
    (0..node_count)
        .map(|index| Node {
            next: u16::try_from(index + 1)
                .ok()
                .filter(|next| usize::from(*next) < node_count),
            value: u32::try_from(index).expect("node_count is at most NODE_COUNT_MAX"),
        })
        .collect()
}

/// Limits: a chain of one node, and the longest legal chain, end to end.
#[test]
fn find_walks_chains_at_their_limits() {
    assert_eq!(find(&chain(1), 0, 0), Some(0));
    assert_eq!(find(&chain(1), 0, 7), None);
    let longest = chain(NODE_COUNT_MAX);
    let last = u16::try_from(NODE_COUNT_MAX - 1).unwrap();
    assert_eq!(find(&longest, 0, u32::from(last)), Some(last));
    assert_eq!(find(&longest, 0, u32::MAX), None);
}

/// Invalid input: a cycle is a bug in the caller, so it panics rather than spinning.
#[test]
#[should_panic(expected = "cycle")]
fn find_panics_on_a_cycle() {
    let mut nodes = chain(3);
    nodes[2].next = Some(0);
    find(&nodes, 0, u32::MAX);
}

/// Limits: empty, one item, exactly full, one past full.
#[test]
fn queue_at_its_limits() {
    let event = Event {
        id: 1,
        kind: EventKind::Created,
    };
    let mut queue = Queue::new(2);
    assert_eq!(queue.pop(), None);
    assert_eq!(queue.push(event), Ok(()));
    assert_eq!(queue.len(), 1);
    assert_eq!(queue.push(event), Ok(()));
    assert_eq!(queue.push(event), Err(QueueFull));
    assert_eq!(queue.len(), 2);
}

/// Invalid input: each error `decode_event` returns gets a case that triggers it.
#[test]
fn decoding_rejects_bad_input() {
    assert_eq!(decode_event(&[]), Err(DecodeError::Truncated));
    assert_eq!(
        decode_event(&[0; EVENT_SIZE - 1]),
        Err(DecodeError::Truncated)
    );
    assert_eq!(
        decode_event(&[0, 0, 0, 0, 3]),
        Err(DecodeError::InvalidKind(3))
    );
    assert_eq!(
        decode_event(&[0, 0, 0, 0, u8::MAX]),
        Err(DecodeError::InvalidKind(u8::MAX))
    );
}

/// Every kind byte, at the extreme ids: decoding never panics, and valid events round-trip.
#[test]
fn decoding_every_kind_byte_is_safe_and_round_trips() {
    for id in [0, 1, u32::MAX] {
        for kind_byte in 0..=u8::MAX {
            let [id_0, id_1, id_2, id_3] = id.to_le_bytes();
            let bytes = [id_0, id_1, id_2, id_3, kind_byte];
            if let Ok(event) = decode_event(&bytes) {
                assert_eq!(encode_event(event), bytes);
            }
        }
    }
}

/// The seed for randomized tests: `TEST_SEED` to replay a failing run, else a fixed one.
fn test_seed() -> u64 {
    let seed = std::env::var("TEST_SEED").ok();
    seed.and_then(|text| text.parse().ok())
        .unwrap_or(0x5EED_1234_ABCD_0001)
}

/// How many inputs each fuzz test tries: `FUZZ_RUNS`, which `cargo xtask check` sets to
/// 100,000, else a few, so an ordinary test run stays fast.
fn fuzz_runs() -> u32 {
    let runs = std::env::var("FUZZ_RUNS").ok();
    runs.and_then(|text| text.parse().ok()).unwrap_or(1_000)
}

/// xorshift64: enough randomness for tests, with no new dependency (R20).
fn next_random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// Randomized against a model: random pushes and pops, compared with `VecDeque` after each
/// step. Set `TEST_SEED` to replay a failing run; the failure message prints the seed.
#[test]
fn queue_matches_a_model_under_random_operations() {
    let seed = test_seed();
    let mut state = seed;
    let mut queue = Queue::new(8);
    let mut model: VecDeque<Event> = VecDeque::new();
    for step in 0..10_000_u32 {
        if next_random(&mut state).is_multiple_of(3) {
            assert_eq!(queue.pop(), model.pop_front(), "seed {seed}, step {step}");
        } else {
            let event = Event {
                id: step,
                kind: EventKind::Updated,
            };
            let expected = if model.len() < 8 {
                Ok(())
            } else {
                Err(QueueFull)
            };
            if expected.is_ok() {
                model.push_back(event);
            }
            assert_eq!(queue.push(event), expected, "seed {seed}, step {step}");
        }
        assert_eq!(queue.len(), model.len(), "seed {seed}, step {step}");
    }
}

/// Fuzz: random bytes of every length up to two events never panic `decode_event`, and
/// whatever decodes encodes back to the same first `EVENT_SIZE` bytes. `cargo xtask check`
/// runs it with `FUZZ_RUNS=100000` in release-safe; `TEST_SEED` replays a failing run.
#[test]
fn fuzz_decode_event() {
    let seed = test_seed();
    let mut state = seed;
    for run in 0..fuzz_runs() {
        let mut bytes = [0_u8; EVENT_SIZE * 2];
        for byte in &mut bytes {
            *byte = next_random(&mut state).to_le_bytes()[0];
        }
        let length_choices = u64::try_from(bytes.len() + 1).unwrap();
        let length = usize::try_from(next_random(&mut state) % length_choices).unwrap();
        let input = &bytes[..length];
        if let Ok(event) = decode_event(input) {
            assert_eq!(
                encode_event(event),
                input[..EVENT_SIZE],
                "seed {seed}, run {run}"
            );
        } else {
            let is_short = length < EVENT_SIZE;
            let is_bad_kind = input.get(EVENT_SIZE - 1).is_some_and(|kind| *kind > 2);
            assert!(
                is_short || is_bad_kind,
                "seed {seed}, run {run}: rejected {input:?}"
            );
        }
    }
}
