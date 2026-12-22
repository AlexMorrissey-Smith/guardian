# AGENTS.md: {{name}} engineering rules (guardian)

This project follows guardian's rules: Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf) for safety-critical code, plus parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), adapted to {{name}}. They apply to **every line of {{name}} you write or change**.

- **Rules** (R) are requirements. **Suggestions** (S) are advice: near-misses, and patterns that often lead to a broken rule.
- Never break a rule silently: meet it, or take an [exception](#3-exceptions).
- **Priorities: safety, then performance, then developer experience.** When unsure, choose the simpler code.
- MUST, MUST NOT, SHOULD and MAY are as in RFC 2119.

`guardian` checks what it can see mechanically, and each finding says what to do instead. A rule checked by "Review" binds as hard as the rest: you are the reviewer. This file has each rule in short: `guardian explain R7` prints one in full, with examples.

## 1. Quick reference

{{rules_table}}

## 2. Workflow

### Before writing code

- Read the code around your change: its limits (`*_max`), error types, assertions and owners. Follow them.
- **Decide limits and owners first.** Every loop, queue and buffer gets a named maximum, and every resource an owner, before you write it.

### While writing code

- Write the assertions with the code: what must be true on entry, and what is true on exit.
- Add a test with each behavior change, including one with invalid input.
- Apply the rules to code you add or change. **Don't refactor untouched code** to comply: fix a break in a function you're changing if the fix is small, otherwise list it in your summary.
- **Read guardian's output after every edit.** A rule finding comes back as an error: fix it before you move on. A suggestion comes back as a note. If nothing reports after your edits, no hook is running: run `{{changed}}` yourself.

### Before you say you're done

- Run `{{check}}`. It MUST pass. If you can't run it, say so; never claim it passed.
- Cover each surviving mutant in its report with a test or an assertion. If no test can notice it, list it in `accepted-mutants.txt` with the reason (S15). A survivor comes back in every later check until you do. Tests that catch under half of your change's mutants fail the check.
- Act on the suggestions `{{advice}}` shows in code you changed, where the fix is cheap.
- Go through the [checklist](#10-before-you-finish) and write the [summary](#summary-format).

### Never weaken a check

MUST NOT delete an assertion, raise a limit, add an exception to get past a finding, raise a baseline count, skip a git hook (`--no-verify`), or change guardian's or the project's check configuration. **If a check seems wrong, stop and ask.** If no one will answer, write the code the check wants; if you can't, record the conflict and your choice in your summary.

## 3. Exceptions

```
{{comment}} R2 exception: the event loop runs until the process receives SIGTERM.
```

- **Format:** `{{comment}} <ID> exception: <reason>`, on the line or in the comment block directly above it; above the function for R3 and R4. The reason says why the code is still safe, in four different words or more: a shorter one waives nothing. "Needed for this to work" is not a reason.
- **File-wide:** a `{{file_comment}}` comment at the top, only when the whole file is the exception: `{{file_comment}} R8 exception: this module is the serializer.`
- **A proof is not an exception.** Code that assumes something can't happen (an `unreachable`, a discarded error) carries a comment of at least {{proof_words_min}} words saying what was checked, and where.
- **Approved list:** in a project with a `docs/exceptions.md`, each exception to a rule needs a row there. Only the user approves a new one.
- MUST NOT add exceptions to code you weren't asked to touch, or before trying to meet the rule. MUST list every new one in your summary.
- A suggestion you judge wrong for this code needs no exception: leave it, and list it under "Suggestions left".

**Baseline.** In an older codebase, `guardian-baseline.txt` records each file's existing violations, and a file fails only when a count rises. It never covers lines you changed. MUST NOT add to it or raise it; when your fixes lower a count, run `{{baseline}}` and say so.

## 4. Tools

## 5. The Power of Ten rules

### R1

**Why:** recursion makes stack depth unbounded, and tools can't prove it ends.

- No recursion, direct or indirect. Use a loop over an explicit stack of fixed size.

### R2

**Why:** a bound turns a hang into a crash that names the bug.

- A loop over a collection or a closed range is bounded. Any other loop's bound is a constant, or asserted before the loop, and running out of it is a bug.
- **Count passes, not items:** pulling from an iterator takes one more pass than there are items, to see the end. <!-- detail -->
- An endless loop is allowed only for a top-level event or server loop, with an R2 exception.
- **Limit everything:** queues, buffers, retries, connections, message sizes, path lengths. At the limit return an error; never grow.
- Queue outside events up to a limit and process them in batches, at your own pace. <!-- detail -->

### R3

**Why:** run-time allocation makes timing unpredictable and can fail mid-operation.

- Compute the worst case, reserve it during setup, and never allocate again. Prefer fixed-size arrays.
- Only setup code allocates: functions whose names start with {{setup_prefixes}}, plus `main` and tests. **The name is a promise:** `setupAndRun` allocates while running. Split setup from the run.
- No array of {{stack_array_bytes_max}} bytes or more on the stack: put it in the struct that owns it.
- Short-lived tools may allocate freely, with a file-wide R3 exception.

### R4

**Why:** a function that fits on one screen can be checked as a unit.

- Count every line from the signature to the closing brace.
- To split, **keep control flow and state changes in the parent**; move straight-line work into helpers that compute and return. Leaf functions are pure.
- Prefer simpler return types: each step from "returns nothing" to "returns a value that can fail" adds cases every caller must handle. <!-- detail -->

### R5

**Why:** an assertion turns a hidden bug into a crash where things first went wrong.

- **Each function over {{function_lines_trivial}} lines of code, without comments and blank lines, asserts something that could be false** about its arguments, result or state. Each file averages {{assertions_per_function_min}} or more per non-test function.
- **No filler:** an assertion that can't fail (an unsigned value `>= 0`, two literals compared, or sums of them, a value assigned on the line above) breaks the rule. A function whose only possible assertions are filler should merge into its caller.
- Assert what must be true and what must never happen. Check important properties twice: before writing a record and after reading it back.
- Write implications as one-line ifs: `if (is_leader) assert(term > 0);`. Assert relationships between constants at compile time. <!-- detail -->
- No side effects in assertions.
- **Assertions catch programmer errors; errors handle bad input.** Never assert on data from files, the network, users, the environment or foreign code.
- Tests are exempt: they check with expectations.

### R6

**Why:** the fewer variables in scope, the fewer things can be wrong at any line.

- Prefer constants. Declare each variable just before its first use, in the narrowest block.
- No mutable global state without an R6 exception. Pass state in.
- Store a value once; don't keep copies or aliases that can drift. Check a value right before you use it.
- Reused buffers leak old data: zero what you send, or track exactly what is valid. <!-- detail -->

### R7

**Why:** most catastrophic production failures come from mishandled non-fatal errors.

- Never discard an error silently. A discard needs a comment saying why it doesn't matter.
- Public functions declare their exact errors, and no errors they can't produce (S17).
- Handle each error where there's context to handle it. When matching on errors or enums, name every case (S16).
- **A failed operation leaves nothing behind:** undo each earlier step (S18), and test it.
- Check parameters: assertions for programmer errors, returned errors for bad input.

### R8

**Why:** generated code is hard to read and check; this is Power of Ten's preprocessor rule.

- No reflection or code generation outside a module that exists for it, marked with a file-wide R8 exception.
- Prefer concrete types. A simple generic container is fine; computation in the type system is not.
- No build options or feature flags unless asked: each doubles the configurations to test.

### R9

**Why:** each level of indirection can dangle, alias or be null, and tools can't follow it.

- At most one level of pointers. A slice of slices is fine.
- **Link objects by index into an array, not by pointer:** indices are bounds-checked, serializable and stable when the array moves.
- No function pointers or hand-written vtables: dispatch with an enum and a `switch`.
- Each pointer cast needs an R9 exception saying why it is valid.

### R10

**Why:** a check that isn't run every time doesn't count.

- Tests pass in a debug build and in the safe release build that ships. Every public declaration is compiled and tested.
- Each test says at the top what it checks and how.

Each behavior change gets the tests that apply:

- **Limits:** empty, one, exactly full, one past full, and the longest legal input.
- **Invalid input:** each error the code can return.
- **Allocation failure:** setup that allocates more than once fails each allocation in turn, leaking nothing.
- **Model:** random operations on a data structure, from a printed, replayable seed, compared with a simple model.
- **Fuzz:** every parser or decoder of outside input. Fuzzing never replaces the limit tests.
- **Failure paths:** inject each failure and check what happens next. Setting a state field by hand tests the field, not the path.
- **Durability:** after a crash, every acknowledged write survived. <!-- detail -->
- **Data and structure:** writing a collection out writes every item, and a reload has every item. <!-- detail -->

## 6. TigerStyle additions

### R11

- No exceptions. Let the formatter wrap a trailing-comma list, or name a long expression.

### R12

- When a split assertion fails, it says which condition broke.

### R13

- `if (index < count)`, not `if (!(index >= count))`: negations hide off-by-one errors.
- Nest a compound condition when its parts mean different things. Decide on purpose whether each `if` needs an `else`; if the other case can't happen, assert that.

### R14

- An **index** starts at 0, a **count** at 1, a **size** is count × unit size. Convert explicitly (`count = index + 1`) and name each for what it is: `event_index`, `event_count`, `event_size`.
- When a division's rounding matters, say which: exact, floor or ceiling.

### R15

- Pass options explicitly; library defaults change. When two arguments of one type could be swapped, take an options struct.

### R16

- Sized types for fields, stored or sent data, and bounded counts and indices; the platform size type only for lengths and indexing. Pick the smallest type that holds the limit, assert it at compile time, convert with a check.

### R17

- **No abbreviations:** `index`, `count`, `source`, `target`. Short numeric loop counters are fine.
- **Units and qualifiers last:** `latency_ms_max`, `node_count_max`.
- Nouns over adjectives. Helpers take their caller's name as prefix (`readSector`, `readSectorCallback`). Callbacks go last. Files open with what matters most. <!-- detail -->

### R18

- Say why the code is this way, or what reading it won't show. Don't narrate.
- Sentences, with a capital and a full stop; end-of-line comments may be phrases.
- Every limit says where its value comes from.

### R19

- Initialize a large struct (a kilobyte or more) in its final home, through a pointer. Don't copy it afterward: others may point into it.

### R20

- No new dependency without asking. No `TODO`, `FIXME`, `XXX` or stubs: finish, or stop and report what's left.
- Write project scripts in {{name}}, not shell.

## 7. Memory, ownership and threads

### R21

**Why:** the compiler assumes undefined behavior never happens, so a bug that triggers it can do anything, far from where it is.

- Know which operations the language leaves undefined, and never rely on how one behaves today.

### R22

- A pointer to many elements travels with its count. Prefer a type that carries both.
- Check the space left before each write: `size - used`, after asserting `used <= size`. `used + length > size` can overflow.

### R24

- **Each resource has one owner** (memory, files, sockets, locks), which releases it once, in `deinit`.
- Pair every `init` with a `deinit`, and release right next to where you acquire.
- A borrowed reference doesn't outlive the call unless the function's documentation says how long it keeps it.
- Don't hand out pointers into a container that can move: return an index, or a copy.

### R25

- Prefer no shared mutable state: each thread owns its data, and messages pass through a bounded queue.
- Shared data is atomic, or guarded by exactly one lock, and the code says which lock guards what.
- Atomics name their memory ordering.
- Code that runs on several threads has a test that runs it on several.

### R26

**Why:** a UI framework builds a view's description whenever and as often as it likes, in an order you don't control. Code that changes state while describing runs an unknown number of times.

## 8. Suggestions

{{suggestions_table}}

- Act on a suggestion in code you're changing when the fix is cheap and clearer. Leave them elsewhere.
- A suggestion never blocks finishing. If one is wrong here, leave it and list it under "Suggestions left".
- **S15 matters most:** a surviving mutant is behavior nothing checks. An equivalent mutant really changes nothing (a ring buffer starting at 1 instead of 0): name each one, with why.

## 9. {{name}} notes

## 10. Before you finish

For the code you changed:

- [ ] No recursion. Every loop, queue and buffer has a named limit. Only setup allocates.
- [ ] Every function is {{function_lines_max}} lines or fewer, with real, split assertions.
- [ ] Outside input is checked with errors; every error is handled; every proof says what was checked.
- [ ] Every resource has one owner; a failure partway leaves nothing behind.
- [ ] Tests cover valid input, invalid input, each limit and each failure path.
- [ ] `{{check}}` passes, run by you after your last change; every surviving mutant is covered or named.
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
