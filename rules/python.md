## Workflow

### Before writing code

<!-- first -->

- Run `python --version`. Use the features of that version and no later one. Before you use a standard-library API you haven't confirmed, check it with `python -m pydoc <name>`.
- Run the project's tools from its own environment: `uv run <tool>` when there is a `uv.lock`, else `.venv/bin/<tool>`. Never install into the system Python.

### Never weaken a check

- The project's check configuration is `pyproject.toml`'s `[tool.ruff]`, `[tool.mypy]` and `[tool.pytest]` tables and `.githooks/`. Don't edit them.
- `{{check}}` picks Ruff's rules and mypy's strictness itself. A `[tool.ruff]` table changes only settings such as the line length, and a `[tool.mypy]` table can only add checks.
- **Never run with `-O` or set `PYTHONOPTIMIZE`:** they strip every `assert`, and R5 with them.

## Exceptions

**Found by Ruff or mypy:** a `# noqa` or `# type: ignore` naming the code, with the rule in the same comment.

```python
value = int(text)  # noqa: PLW2901  # R6 exception: the loop variable is refined, not replaced.
```

- A bare `# noqa` or `# type: ignore`, with no code or no rule, is itself reported (R10).
- A file-wide exception is a `#` comment before the module's first statement (its docstring may come first).

### R1

- That includes recursion through callbacks, `functools.partial`, and calls on variables or attributes, which the call graph can't follow. It does follow `self.`, `super()` and imported names across modules.
- Python's own data structures don't recurse when they are freed, so a recursive type is fine. Walking it recursively is not: walk it with an explicit stack.
- `sys.setrecursionlimit` is never the fix.

```python
stack = [root]
for _ in range(NODE_COUNT_MAX):
	if not stack:
		break
	node = stack.pop()
	# ... visit node; push children after asserting len(stack) < DEPTH_MAX ...
```

### R2

- The endless form is `while True`. Every other `while` needs a bound: a constant, or one asserted before the loop.
- **Iterators can be endless:** `itertools.count()`, `cycle()`, `repeat()` without a count, and a generator with `while True` inside. Bound each with `itertools.islice(iterator, LIMIT)`.
- **Queues have a size:** `queue.Queue(maxsize=LIMIT)`, `asyncio.Queue(maxsize=LIMIT)`, `collections.deque(maxlen=LIMIT)`. A `maxsize` of 0 is no bound. Bound tasks and threads with a fixed pool (`ThreadPoolExecutor(max_workers=...)`).

```python
cursor = start
# A list of n nodes takes at most n hops, plus one pass to see the end.
for _ in range(len(nodes) + 1):
	if cursor is None:
		return None
	if nodes[cursor].value == target:
		return cursor
	cursor = nodes[cursor].next
raise AssertionError("more hops than nodes: the list has a cycle")
```

### R3

<!-- replace -->

**In Python this rule is about bounded memory.** Python allocates on almost every line (an integer, a string, a call), so "never allocate" can't be met. What can be met: memory stops growing once setup is done.

- **Create each collection in setup, with its bound,** and never let it grow past it (R2). Check the length before each `append` and return an error at the limit.
- **Setup code** is functions whose names start with {{setup_prefixes}}. **The name is a promise:** `setup_and_run` grows while running. Split setup from the run.
- **At run time,** `tests/test_no_alloc.py` measures each hot path with `tracemalloc` after setup, and fails if the memory it holds grows. Add each new hot path to it.
- Reuse buffers (`bytearray`, `memoryview`, preallocated lists) instead of building new ones in a loop. `"".join(parts)` once, not `+=` on a string in a loop.
- Short-lived tools may allocate freely, with a file-wide R3 exception.

### R4

- Count from the `def` line to the function's last line, decorators excluded.
- Simpler return types, in order: `None`, `bool`, `int`, `int | None`, a result that can raise.

### R5

- `assert` is the assertion. **It vanishes under `python -O`,** so never run with `-O`; `{{check}}` runs the tests with assertions on.
- Implications are one-line ifs: `if is_leader: assert term > 0`.
- Assert relationships between constants at import time, at module level, next to the constants:

```python
NODE_COUNT_MAX = 1 << 16
EVENT_SIZE = 5
assert EVENT_SIZE == struct.calcsize("<IB")  # The wire format is 4 + 1 bytes.
```

- **Prefer types that make the assertion unnecessary:** an `enum.Enum` instead of an `int` code, a frozen dataclass whose `__post_init__` validates.

### R6

- Mutable global state is a module-level `list`, `dict` or `set` (or one built by a call), any module-level name rebound after import, and the `global` and `nonlocal` statements. Module-level constants are `UPPER_CASE` and never rebound; mark them `Final`.
- Don't reuse a name for an unrelated value. Rebinding to refine the same value (`text = text.strip()`) is fine.
- Names private to a module start with `_`. Export only what another module uses, through `__all__`.

### R7

- **No bare `except:`,** and no `except` whose body is only `pass` or `...`: both drop the error.
- `except Exception` or `except BaseException` only at a top-level boundary that logs and re-raises or exits (S16).
- **Public functions raise exception classes the module defines,** subclasses of one base error per module, and say which in their docstring. Not `Exception`, not a bare `ValueError` for everything.
- Catch the narrowest exception, around the fewest lines. `try` / `except` / `else`: the `else` holds what runs only on success.
- **Don't leave `self` half-updated:** do the work that can raise first, then change state (S18). `with` releases resources when an exception escapes, but can't undo a change to an object that outlives the call.
- Never `except` an `AssertionError` to keep going: the state that failed the check is still there.

### R8

- No `eval`, `exec`, `compile` or `__import__`, and no `importlib.import_module` with a computed name.
- No metaclasses, no `__getattr__` or `__getattribute__` that invents attributes, and no `globals()` or `locals()` written to.
- No `getattr`, `setattr` or `delattr` with a computed name. With a literal name, write the attribute.
- **No monkeypatching:** never assign to another module's or class's attributes. Tests use dependency injection, or `unittest.mock.patch` in a `with` block.
- Decorators from the standard library (`dataclass`, `property`, `functools.cache`) are fine. A decorator you write is a function that returns a function: keep it to one level.

### R9

<!-- replace -->

**In Python this rule is about dispatch the reader can follow.** There are no raw pointers, but indirection hides the same way: behind a value whose type says nothing.

- **No `typing.Any`,** explicit or implicit (an unannotated parameter). `object` with a check, a `Protocol`, or a union says what the code accepts.
- **No dispatch tables of functions** (a `dict` from key to callable). Dispatch with `match` over an `enum.Enum`, which mypy checks is exhaustive with `assert_never`:

```python
class Operation(enum.Enum):
	ADD = enum.auto()
	SUBTRACT = enum.auto()


def apply(operation: Operation, a: int, b: int) -> int:
	match operation:
		case Operation.ADD:
			return a + b
		case Operation.SUBTRACT:
			return a - b
		case _:
			assert_never(operation)
```

- Passing a function to `map`, `sorted(key=...)` or a callback parameter is fine: the call is in plain sight.
- **Link objects by index into a list,** not by object references that form cycles. Indices are bounds-checked, serializable, and don't keep objects alive.

### R10

<!-- replace -->

- `{{check}}` runs the tests under `python -X dev -W error`: development mode, with every warning an error and assertions on. It also runs `ruff check`, `ruff format --check` and `mypy --strict`, and each MUST be clean.
- Every public function is called by a test. Each test says at the top, in its docstring, what it checks and how.

Each behavior change gets the tests that apply:

- **Limits:** empty, one, exactly full, one past full, and the longest legal input.
- **Invalid input:** each exception the code can raise.
- **Bounded memory:** each hot path in `tests/test_no_alloc.py` (R3).
- **Model:** random operations on a data structure, from a printed, replayable seed (`random.Random(seed)`, seed from `TEST_SEED`), compared with a simple model.
- **Fuzz:** every parser or decoder of outside input gets a `test_fuzz_<name>` test that feeds it seeded random input as many times as `FUZZ_RUNS` says (a few by default). Mix random bytes with mutations of valid input. Fuzzing never replaces the limit tests.
- **Failure paths:** inject each failure and check what happens next: a writer that raises after N bytes, a missing or read-only directory, a truncated file. Setting a state field by hand tests the field, not the path.
- **Durability:** after a crash, every acknowledged write survived.
- **Data and structure:** writing a collection out writes every item, and a reload has every item.

### R11

- `ruff format` indents with tabs and wraps code at 100 columns, a tab counting as 4, but not strings or comments. Split a long string by implicit concatenation inside parentheses.

### R14

- Where mixing them up would be costly, make them types: `EventIndex = NewType("EventIndex", int)`.
- `/` on integers gives a `float`. Use `//` for floor division, and `-(-a // b)` or `math.ceil` for ceiling, and say which rounding you mean.

### R15

- Options go in a frozen `@dataclass` or as keyword-only arguments (after `*`), so the call site names them: `open_store(path, *, mode=Mode.READ_ONLY)`.
- **An enum, not a `bool` parameter.** Where a `bool` stays, it is keyword-only.

### R16

<!-- replace -->

**In Python this rule is about types.** `int` has no size, so what the rule asks for is that every value's type is written down and checked.

- **Every function is fully annotated,** parameters and return, and `mypy --strict` is clean. No `Any` (R9).
- **Bounded integers are asserted:** where a value must fit a wire or file format, assert its range where it is built (`assert 0 <= index < 1 << 16`).
- **Convert outside data with a check:** `int(text)` inside a `try` that raises the module's own error, never a bare `int(...)` on input. Parse at the boundary into typed values (a dataclass, an enum).
- `typing.cast` needs an R16 exception saying why the cast is valid.

### R17

- `snake_case` functions, variables and modules; `CapWords` classes; `UPPER_CASE` constants. A module runs: constants, types, functions, then `if __name__ == "__main__":`.

### R19

<!-- replace -->

- **Don't copy large values by accident.** Slicing a `list`, `bytes` or `str` copies it: slice a `memoryview` of `bytes` or a `bytearray` instead, and pass indices rather than sub-lists.
- Build a large structure once, where it will live, and pass it by reference (every Python object is). Don't `copy.deepcopy` it to be safe.

### R20

- A dependency is any package in `pyproject.toml`, dev dependencies included.
- No `breakpoint()`, `pdb` or `print` debugging left in.

### R22

<!-- replace -->

- A sequence carries its length. Reading from a `bytes` or `memoryview` checks bounds; still check the length before you parse a record, so a short input raises your error, not an `IndexError`.

### R24

<!-- replace -->

- **Each resource has one owner,** which releases it in a `with` block: files, sockets, locks, processes. Never rely on garbage collection to close anything.
- A class that owns a resource is a context manager (`__enter__` / `__exit__`) or has an explicit `close()`, and its owner uses it in a `with`.
- A borrowed object isn't stored past the call unless the function's docstring says how long it is kept.

### R25

- Prefer no shared mutable state: each thread owns its data, and messages pass through a bounded `queue.Queue(maxsize=...)`.
- **The GIL is not a lock for your data.** `x += 1` on shared data is a race, and free-threaded Python (3.13+) has no GIL at all. Guard shared data with exactly one `threading.Lock`, used in a `with` block, and say which lock guards what.
- `asyncio` code has the same rule at every `await`: state another task can change is guarded, or owned by one task.

## Tools

| Command                                 | What it does                                                                                       |
| --------------------------------------- | -------------------------------------------------------------------------------------------------- |
| `guardian lint [path...]`               | The rules guardian checks from syntax. `--advice` adds suggestions; `--changed` only changed lines |
| `guardian check`                        | Tests under `-X dev -W error`, Ruff, `ruff format`, mypy, changed lines, call graph, mutants, fuzz |
| `guardian callgraph`                    | Recursion across modules, from the source                                                          |
| `guardian mutate [--changed] [file...]` | Mutation testing, in parallel copies of the project                                                |
| `guardian fuzz [--runs n]`              | The fuzz tests                                                                                     |
| `guardian report`                       | The findings ranked as a plan of work, in `.guardian/report.md`                                    |
| `guardian baseline`                     | Records today's counts in `guardian-baseline.txt`                                                  |
| `{{unit}}`                              | The project's tests: the fast loop while you work                                                  |

The edit hook doesn't run mypy, which takes seconds; `guardian check` does. Run `mypy --strict .` yourself as you go. `guardian check` writes `.guardian/check-report.txt`; it mutation-tests only the functions you changed, so run it when the work is done.

## Python notes

- **guardian's per-file checks read syntax only.** They can't see types; mypy and Ruff can.
- **Test code** is code under `tests/`, in a file named `test_*.py` or `*_test.py`, or `conftest.py`. Test code may allocate, may use `Any` in fixtures, and doesn't count toward assertion density.
- **`if __name__ == "__main__":`** holds one call to a `main()` function; `main` may allocate and print.
- **Type checking is part of the build:** code mypy rejects doesn't pass `{{check}}`, as code that doesn't compile wouldn't.
