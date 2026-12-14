# AGENTS.md: Python engineering rules (guardian)

This project follows guardian's rules: Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf) for safety-critical code, plus parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), adapted to Python. They apply to **every line of Python you write or change**.

- **Rules** (R) are requirements. **Suggestions** (S) are advice: near-misses, and patterns that often lead to a broken rule.
- Never break a rule silently: meet it, or take an [exception](#3-exceptions).
- **Priorities: safety, then performance, then developer experience.** When unsure, choose the simpler code.
- MUST, MUST NOT, SHOULD and MAY are as in RFC 2119.

`guardian` checks what it can see mechanically, and each finding says what to do instead. A rule checked by "Review" binds as hard as the rest: you are the reviewer.

## 1. Quick reference

| ID  | Rule                                                             | Checked by                                                                      |
| --- | ---------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| R1  | No recursion; simple control flow                                | `lint` within a file; `callgraph` across modules, from the source               |
| R2  | Every loop, queue and buffer has a fixed upper bound             | `lint`: `while True`, endless `itertools`, queues without a `maxsize`           |
| R3  | No allocation after initialization; no large stack frames        | `tests/test_no_alloc.py` (`tracemalloc`); review                                |
| R4  | Functions are 60 lines or fewer                                  | `lint`                                                                          |
| R5  | Every function checks its inputs or result; no filler assertions | `lint`: density per file, assertions that can't fail; tests never run with `-O` |
| R6  | Smallest possible scope; no mutable globals                      | `lint`: module-level mutable state, `global`, `nonlocal`                        |
| R7  | Handle every error; validate every parameter                     | `lint`: bare and empty `except`; Ruff                                           |
| R8  | No metaprogramming beyond the simple                             | `lint`: `eval`, `exec`, metaclasses, computed `getattr`/`setattr`               |
| R9  | One level of pointers; no function pointers; casts justified     | `lint`: `Any`, dispatch tables of functions                                     |
| R10 | Tests pass in debug and safe builds; every check is clean        | `guardian check`: tests under `-X dev -W error`, Ruff, mypy `--strict`          |
| R11 | Lines are 100 columns or fewer                                   | `ruff format`; `lint` for what it can't wrap                                    |
| R12 | Split compound assertions                                        | `lint`                                                                          |
| R13 | Simple, positive conditions                                      | Review                                                                          |
| R14 | Index, count and size are different quantities                   | Review                                                                          |
| R15 | Explicit options at call sites                                   | Review; `lint`: `bool` parameters that aren't keyword-only                      |
| R16 | Explicitly sized integers for data; checked conversions          | mypy `--strict`; `lint`: missing annotations                                    |
| R17 | Names carry meaning; units and qualifiers go last                | Review                                                                          |
| R18 | Comments explain why                                             | Review                                                                          |
| R19 | Large values are built in place and never copied                 | Review                                                                          |
| R20 | No new dependencies, no new TODOs                                | `lint`: `TODO`, `FIXME`, `XXX`; Ruff: `breakpoint()`                            |
| R22 | Every buffer travels with its size                               | The language: sequences carry their length                                      |
| R24 | Ownership and lifetime are explicit                              | Review; Ruff: `open` outside `with`                                             |
| R25 | Shared state is atomic or locked                                 | Review                                                                          |

## 2. Workflow

### Before writing code

- Run `python --version`. Use the features of that version and no later one. Before you use a standard-library API you haven't confirmed, check it with `python -m pydoc <name>`.
- Run the project's tools from its own environment: `uv run <tool>` when there is a `uv.lock`, else `.venv/bin/<tool>`. Never install into the system Python.

- Read the code around your change: its limits (`*_max`), error types, assertions and owners. Follow them.
- **Decide limits and owners first.** Every loop, queue and buffer gets a named maximum, and every resource an owner, before you write it.

### While writing code

- Write the assertions with the code: what must be true on entry, and what is true on exit.
- Add a test with each behavior change, including one with invalid input.
- Apply the rules to code you add or change. **Don't refactor untouched code** to comply: fix a break in a function you're changing if the fix is small, otherwise list it in your summary.
- **Read guardian's output after every edit.** A rule finding comes back as an error: fix it before you move on. A suggestion comes back as a note. If nothing reports after your edits, no hook is running: run `guardian lint --changed` yourself.

### Before you say you're done

- Run `guardian check`. It MUST pass. If you can't run it, say so; never claim it passed.
- Cover each surviving mutant in its report with a test or an assertion, or name it as equivalent (S15).
- Act on the suggestions `guardian lint --advice` shows in code you changed, where the fix is cheap.
- Go through the [checklist](#10-before-you-finish) and write the [summary](#summary-format).

### Never weaken a check

MUST NOT delete an assertion, raise a limit, add an exception to get past a finding, raise a baseline count, skip a git hook (`--no-verify`), or change guardian's or the project's check configuration. **If a check seems wrong, stop and ask.** If no one will answer, write the code the check wants; if you can't, record the conflict and your choice in your summary.

- The project's check configuration is `pyproject.toml`'s `[tool.ruff]`, `[tool.mypy]` and `[tool.pytest]` tables and `.githooks/`. Don't edit them.
- `guardian check` picks Ruff's rules and mypy's strictness itself. A `[tool.ruff]` table changes only settings such as the line length, and a `[tool.mypy]` table can only add checks.
- **Never run with `-O` or set `PYTHONOPTIMIZE`:** they strip every `assert`, and R5 with them.

## 3. Exceptions

```
# R2 exception: the event loop runs until the process receives SIGTERM.
```

- **Format:** `# <ID> exception: <reason>`, on the line or in the comment block directly above it; above the function for R3 and R4. The reason says why the code is still safe. "Needed for this to work" is not a reason.
- **File-wide:** a `#` comment at the top, only when the whole file is the exception: `# R8 exception: this module is the serializer.`
- **A proof is not an exception.** Code that assumes something can't happen (an `unreachable`, a discarded error) carries a comment of at least 4 words saying what was checked, and where.
- MUST NOT add exceptions to code you weren't asked to touch, or before trying to meet the rule. MUST list every new one in your summary.
- A suggestion you judge wrong for this code needs no exception: leave it, and list it under "Suggestions left".

**Baseline.** In an older codebase, `guardian-baseline.txt` records each file's existing violations, and a file fails only when a count rises. It never covers lines you changed. MUST NOT add to it or raise it; when your fixes lower a count, run `guardian baseline` and say so.

**Found by Ruff or mypy:** a `# noqa` or `# type: ignore` naming the code, with the rule in the same comment.

```python
value = int(text)  # noqa: PLW2901  # R6 exception: the loop variable is refined, not replaced.
```

- A bare `# noqa` or `# type: ignore`, with no code or no rule, is itself reported (R10).
- A file-wide exception is a `#` comment before the module's first statement (its docstring may come first).

## 4. The Power of Ten rules

### R1: No recursion; simple control flow

**Why:** recursion makes stack depth unbounded, and tools can't prove it ends.

- No recursion, direct or indirect. Use a loop over an explicit stack of fixed size.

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

### R2: Every loop, queue and buffer has a fixed upper bound

**Why:** a bound turns a hang into a crash that names the bug.

- A loop over a collection or a closed range is bounded. Any other loop's bound is a constant, or asserted before the loop, and running out of it is a bug.
- **Count passes, not items:** pulling from an iterator takes one more pass than there are items, to see the end.
- An endless loop is allowed only for a top-level event or server loop, with an R2 exception.
- **Limit everything:** queues, buffers, retries, connections, message sizes, path lengths. At the limit return an error; never grow.
- Queue outside events up to a limit and process them in batches, at your own pace.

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

### R3: No allocation after initialization; no large stack frames

**In Python this rule is about bounded memory.** Python allocates on almost every line (an integer, a string, a call), so "never allocate" can't be met. What can be met: memory stops growing once setup is done.

- **Create each collection in setup, with its bound,** and never let it grow past it (R2). Check the length before each `append` and return an error at the limit.
- **Setup code** is functions whose names start with `__init__`, `new`, `init`, `create`, `setup`, `build` or `test`. **The name is a promise:** `setup_and_run` grows while running. Split setup from the run.
- **At run time,** `tests/test_no_alloc.py` measures each hot path with `tracemalloc` after setup, and fails if the memory it holds grows. Add each new hot path to it.
- Reuse buffers (`bytearray`, `memoryview`, preallocated lists) instead of building new ones in a loop. `"".join(parts)` once, not `+=` on a string in a loop.
- Short-lived tools may allocate freely, with a file-wide R3 exception.

### R4: Functions are 60 lines or fewer

**Why:** a function that fits on one screen can be checked as a unit.

- Count every line from the signature to the closing brace.
- To split, **keep control flow and state changes in the parent**; move straight-line work into helpers that compute and return. Leaf functions are pure.
- Prefer simpler return types: each step from "returns nothing" to "returns a value that can fail" adds cases every caller must handle.

- Count from the `def` line to the function's last line, decorators excluded.
- Simpler return types, in order: `None`, `bool`, `int`, `int | None`, a result that can raise.

### R5: Every function checks its inputs or result; no filler assertions

**Why:** an assertion turns a hidden bug into a crash where things first went wrong.

- **Each function over 5 lines asserts something that could be false** about its arguments, result or state. Each file averages 2 or more per non-test function.
- **No filler:** an assertion that can't fail (an unsigned value `>= 0`, a value assigned on the line above) breaks the rule. A function whose only possible assertions are filler should merge into its caller.
- Assert what must be true and what must never happen. Check important properties twice: before writing a record and after reading it back.
- Write implications as one-line ifs: `if (is_leader) assert(term > 0);`. Assert relationships between constants at compile time.
- No side effects in assertions.
- **Assertions catch programmer errors; errors handle bad input.** Never assert on data from files, the network, users, the environment or foreign code.
- Tests are exempt: they check with expectations.

- `assert` is the assertion. **It vanishes under `python -O`,** so never run with `-O`; `guardian check` runs the tests with assertions on.
- Implications are one-line ifs: `if is_leader: assert term > 0`.
- Assert relationships between constants at import time, at module level, next to the constants:

```python
NODE_COUNT_MAX = 1 << 16
EVENT_SIZE = 5
assert EVENT_SIZE == struct.calcsize("<IB")  # The wire format is 4 + 1 bytes.
```

- **Prefer types that make the assertion unnecessary:** an `enum.Enum` instead of an `int` code, a frozen dataclass whose `__post_init__` validates.

### R6: Smallest possible scope; no mutable globals

**Why:** the fewer variables in scope, the fewer things can be wrong at any line.

- Prefer constants. Declare each variable just before its first use, in the narrowest block.
- No mutable global state without an R6 exception. Pass state in.
- Store a value once; don't keep copies or aliases that can drift. Check a value right before you use it.
- Reused buffers leak old data: zero what you send, or track exactly what is valid.

- Mutable global state is a module-level `list`, `dict` or `set` (or one built by a call), any module-level name rebound after import, and the `global` and `nonlocal` statements. Module-level constants are `UPPER_CASE` and never rebound; mark them `Final`.
- Don't reuse a name for an unrelated value. Rebinding to refine the same value (`text = text.strip()`) is fine.
- Names private to a module start with `_`. Export only what another module uses, through `__all__`.

### R7: Handle every error; validate every parameter

**Why:** most catastrophic production failures come from mishandled non-fatal errors.

- Never discard an error silently. A discard needs a comment saying why it doesn't matter.
- Public functions declare their exact errors, and no errors they can't produce (S17).
- Handle each error where there's context to handle it. When matching on errors or enums, name every case (S16).
- **A failed operation leaves nothing behind:** undo each earlier step (S18), and test it.
- Check parameters: assertions for programmer errors, returned errors for bad input.

- **No bare `except:`,** and no `except` whose body is only `pass` or `...`: both drop the error.
- `except Exception` or `except BaseException` only at a top-level boundary that logs and re-raises or exits (S16).
- **Public functions raise exception classes the module defines,** subclasses of one base error per module, and say which in their docstring. Not `Exception`, not a bare `ValueError` for everything.
- Catch the narrowest exception, around the fewest lines. `try` / `except` / `else`: the `else` holds what runs only on success.
- **Don't leave `self` half-updated:** do the work that can raise first, then change state (S18). `with` releases resources when an exception escapes, but can't undo a change to an object that outlives the call.
- Never `except` an `AssertionError` to keep going: the state that failed the check is still there.

### R8: No metaprogramming beyond the simple

**Why:** generated code is hard to read and check; this is Power of Ten's preprocessor rule.

- No reflection or code generation outside a module that exists for it, marked with a file-wide R8 exception.
- Prefer concrete types. A simple generic container is fine; computation in the type system is not.
- No build options or feature flags unless asked: each doubles the configurations to test.

- No `eval`, `exec`, `compile` or `__import__`, and no `importlib.import_module` with a computed name.
- No metaclasses, no `__getattr__` or `__getattribute__` that invents attributes, and no `globals()` or `locals()` written to.
- No `getattr`, `setattr` or `delattr` with a computed name. With a literal name, write the attribute.
- **No monkeypatching:** never assign to another module's or class's attributes. Tests use dependency injection, or `unittest.mock.patch` in a `with` block.
- Decorators from the standard library (`dataclass`, `property`, `functools.cache`) are fine. A decorator you write is a function that returns a function: keep it to one level.

### R9: One level of pointers; no function pointers; casts justified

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

### R10: Tests pass in debug and safe builds; every check is clean

- `guardian check` runs the tests under `python -X dev -W error`: development mode, with every warning an error and assertions on. It also runs `ruff check`, `ruff format --check` and `mypy --strict`, and each MUST be clean.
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

## 5. TigerStyle additions

### R11: Lines are 100 columns or fewer

- No exceptions. Let the formatter wrap a trailing-comma list, or name a long expression.

- `ruff format` indents with tabs and wraps code at 100 columns, a tab counting as 4, but not strings or comments. Split a long string by implicit concatenation inside parentheses.

### R12: Split compound assertions

- When a split assertion fails, it says which condition broke.

### R13: Simple, positive conditions

- `if (index < count)`, not `if (!(index >= count))`: negations hide off-by-one errors.
- Nest a compound condition when its parts mean different things. Decide on purpose whether each `if` needs an `else`; if the other case can't happen, assert that.

### R14: Index, count and size are different quantities

- An **index** starts at 0, a **count** at 1, a **size** is count × unit size. Convert explicitly (`count = index + 1`) and name each for what it is: `event_index`, `event_count`, `event_size`.
- When a division's rounding matters, say which: exact, floor or ceiling.

- Where mixing them up would be costly, make them types: `EventIndex = NewType("EventIndex", int)`.
- `/` on integers gives a `float`. Use `//` for floor division, and `-(-a // b)` or `math.ceil` for ceiling, and say which rounding you mean.

### R15: Explicit options at call sites

- Pass options explicitly; library defaults change. When two arguments of one type could be swapped, take an options struct.

- Options go in a frozen `@dataclass` or as keyword-only arguments (after `*`), so the call site names them: `open_store(path, *, mode=Mode.READ_ONLY)`.
- **An enum, not a `bool` parameter.** Where a `bool` stays, it is keyword-only.

### R16: Explicitly sized integers for data; checked conversions

**In Python this rule is about types.** `int` has no size, so what the rule asks for is that every value's type is written down and checked.

- **Every function is fully annotated,** parameters and return, and `mypy --strict` is clean. No `Any` (R9).
- **Bounded integers are asserted:** where a value must fit a wire or file format, assert its range where it is built (`assert 0 <= index < 1 << 16`).
- **Convert outside data with a check:** `int(text)` inside a `try` that raises the module's own error, never a bare `int(...)` on input. Parse at the boundary into typed values (a dataclass, an enum).
- `typing.cast` needs an R16 exception saying why the cast is valid.

### R17: Names carry meaning; units and qualifiers go last

- **No abbreviations:** `index`, `count`, `source`, `target`. Short numeric loop counters are fine.
- **Units and qualifiers last:** `latency_ms_max`, `node_count_max`.
- Nouns over adjectives. Helpers take their caller's name as prefix (`readSector`, `readSectorCallback`). Callbacks go last. Files open with what matters most.

- `snake_case` functions, variables and modules; `CapWords` classes; `UPPER_CASE` constants. A module runs: constants, types, functions, then `if __name__ == "__main__":`.

### R18: Comments explain why

- Say why the code is this way, or what reading it won't show. Don't narrate.
- Sentences, with a capital and a full stop; end-of-line comments may be phrases.
- Every limit says where its value comes from.

### R19: Large values are built in place and never copied

- **Don't copy large values by accident.** Slicing a `list`, `bytes` or `str` copies it: slice a `memoryview` of `bytes` or a `bytearray` instead, and pass indices rather than sub-lists.
- Build a large structure once, where it will live, and pass it by reference (every Python object is). Don't `copy.deepcopy` it to be safe.

### R20: No new dependencies, no new TODOs

- No new dependency without asking. No `TODO`, `FIXME`, `XXX` or stubs: finish, or stop and report what's left.
- Write project scripts in Python, not shell.

- A dependency is any package in `pyproject.toml`, dev dependencies included.
- No `breakpoint()`, `pdb` or `print` debugging left in.

## 6. Memory, ownership and threads

### R22: Every buffer travels with its size

- A sequence carries its length. Reading from a `bytes` or `memoryview` checks bounds; still check the length before you parse a record, so a short input raises your error, not an `IndexError`.

### R24: Ownership and lifetime are explicit

- **Each resource has one owner,** which releases it in a `with` block: files, sockets, locks, processes. Never rely on garbage collection to close anything.
- A class that owns a resource is a context manager (`__enter__` / `__exit__`) or has an explicit `close()`, and its owner uses it in a `with`.
- A borrowed object isn't stored past the call unless the function's docstring says how long it is kept.

### R25: Shared state is atomic or locked

- Prefer no shared mutable state: each thread owns its data, and messages pass through a bounded queue.
- Shared data is atomic, or guarded by exactly one lock, and the code says which lock guards what.
- Atomics name their memory ordering.
- Code that runs on several threads has a test that runs it on several.

- Prefer no shared mutable state: each thread owns its data, and messages pass through a bounded `queue.Queue(maxsize=...)`.
- **The GIL is not a lock for your data.** `x += 1` on shared data is a race, and free-threaded Python (3.13+) has no GIL at all. Guard shared data with exactly one `threading.Lock`, used in a `with` block, and say which lock guards what.
- `asyncio` code has the same rule at every `await`: state another task can change is guarded, or owned by one task.

## 7. Suggestions

| ID  | Protects | Fires on                                                      | Found by                                   |
| --- | -------- | ------------------------------------------------------------- | ------------------------------------------ |
| S1  | R4       | A function at 80% of the length limit                         | `lint`                                     |
| S2  | R5       | A function over 5 lines with no assertions                    | `lint`                                     |
| S3  | R13      | A negated condition, `!(...)`                                 | `lint`: `not (...)`                        |
| S4  | R13      | An `if` / `else if` chain of three or more branches           | `lint`: `if` / `elif` chains               |
| S5  | R14      | A plain `/` on integers                                       | Review                                     |
| S6  | R15      | Options left unnamed at the call site                         | `lint`: `**kwargs` passed through          |
| S7  | R15      | Two adjacent parameters of the same number or `bool` type     | `lint`                                     |
| S9  | R17      | An abbreviation in a name (`idx`, `cnt`, `src`, `dst`, `buf`) | `lint`                                     |
| S10 | R17      | A `max_` or `min_` prefix                                     | `lint`                                     |
| S11 | R8, R9   | A parameter whose type accepts anything                       | `lint`: a parameter typed `object`         |
| S13 | R20      | Printing outside a test                                       | Ruff: `print`                              |
| S15 | R5, R10  | A code change that no test or assertion notices               | `mutate`                                   |
| S16 | R7       | A catch-all over errors or enum values                        | `lint`: `except Exception`                 |
| S17 | R7       | A declared error nothing produces                             | `lint`: an exception class nothing raises  |
| S18 | R7, R24  | A failure path that leaves state half-changed                 | `lint`: a `raise` after a change to `self` |
| S23 | R7       | Indexing or slicing that can panic                            | Ruff                                       |

- Act on a suggestion in code you're changing when the fix is cheap and clearer. Leave them elsewhere.
- A suggestion never blocks finishing. If one is wrong here, leave it and list it under "Suggestions left".
- **S15 matters most:** a surviving mutant is behavior nothing checks. An equivalent mutant really changes nothing (a ring buffer starting at 1 instead of 0): name each one, with why.

## 8. Tools

| Command                                 | What it does                                                                                       |
| --------------------------------------- | -------------------------------------------------------------------------------------------------- |
| `guardian lint [path...]`               | The rules guardian checks from syntax. `--advice` adds suggestions; `--changed` only changed lines |
| `guardian check`                        | Tests under `-X dev -W error`, Ruff, `ruff format`, mypy, changed lines, call graph, mutants, fuzz |
| `guardian callgraph`                    | Recursion across modules, from the source                                                          |
| `guardian mutate [--changed] [file...]` | Mutation testing, in parallel copies of the project                                                |
| `guardian fuzz [--runs n]`              | The fuzz tests                                                                                     |
| `guardian report`                       | The findings ranked as a plan of work, in `.guardian/report.md`                                    |
| `guardian baseline`                     | Records today's counts in `guardian-baseline.txt`                                                  |
| `python -m pytest`                              | The project's tests: the fast loop while you work                                                  |

The edit hook doesn't run mypy, which takes seconds; `guardian check` does. Run `mypy --strict .` yourself as you go. `guardian check` writes `.guardian/check-report.txt`; it mutation-tests only the functions you changed, so run it when the work is done.

## 9. Python notes

- **guardian's per-file checks read syntax only.** They can't see types; mypy and Ruff can.
- **Test code** is code under `tests/`, in a file named `test_*.py` or `*_test.py`, or `conftest.py`. Test code may allocate, may use `Any` in fixtures, and doesn't count toward assertion density.
- **`if __name__ == "__main__":`** holds one call to a `main()` function; `main` may allocate and print.
- **Type checking is part of the build:** code mypy rejects doesn't pass `guardian check`, as code that doesn't compile wouldn't.

## 10. Before you finish

For the code you changed:

- [ ] No recursion. Every loop, queue and buffer has a named limit. Only setup allocates.
- [ ] Every function is 60 lines or fewer, with real, split assertions.
- [ ] Outside input is checked with errors; every error is handled; every proof says what was checked.
- [ ] Every resource has one owner; a failure partway leaves nothing behind.
- [ ] Tests cover valid input, invalid input, each limit and each failure path.
- [ ] `guardian check` passes, run by you after your last change; every surviving mutant is covered or named.
- [ ] No new baseline counts, dependencies, TODOs or stubs; no skipped hooks.

### Summary format

```markdown
**Changed:** <what and why, one line per file or area>
**Verified:** <commands you ran and their result>
**Check report:** <result; mutation score per file; each surviving mutant and what you did; fuzz runs>
**Exceptions added:** <ID, file:line, reason>, or "none"
**Suggestions left:** <ID, file:line, why>, or "none"
**Existing rule breaks left alone:** <ID, file:line>, or "none"
**Not done / needs a decision:** <anything left>, or "none"
```
