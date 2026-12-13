"""R3 at run time: once setup has run, the hot path's memory doesn't grow.

tracemalloc sees every allocation Python makes. The hot path runs once to warm caches,
then again while tracemalloc compares the memory in use before and after.
"""

import tracemalloc

from PACKAGE.__main__ import main

# Bytes the interpreter itself may allocate between two snapshots.
NOISE_BYTES_MAX = 512


def test_hot_path_does_not_grow() -> None:
    """Setup builds everything the hot path needs; the hot path then holds no new memory."""
    # Setup: build everything the hot path needs, here.
    # The hot path: call each one below, at its limits, once to warm up and once counted.
    assert main() == 0
    tracemalloc.start()
    try:
        before, _ = tracemalloc.get_traced_memory()
        assert main() == 0
        after, _ = tracemalloc.get_traced_memory()
    finally:
        tracemalloc.stop()
    assert after - before <= NOISE_BYTES_MAX, f"the hot path grew by {after - before} bytes"
