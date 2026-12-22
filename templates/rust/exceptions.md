# Approved exceptions

Each `<ID> exception:` comment in the code needs a row here, which a person adds. A folder approves every file in it. `guardian lint` fails on an exception with no row.

| Rule | Where               | Reason                                                |
| ---- | ------------------- | ----------------------------------------------------- |
| R6   | `tests/no_alloc.rs` | A global allocator is global by nature                |
| R9   | `tests/no_alloc.rs` | `GlobalAlloc` is unsafe; it only forwards to `System` |
