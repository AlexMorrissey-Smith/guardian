# guardian

Power of Ten rules for Zig, Rust and C, with one analyser that runs on any source tree. Nothing is copied into the project it checks: point `guardian` at the code and it reports which rules are broken, with a one-line fix for each.

The rules are Gerard Holzmann's [Power of Ten](https://spinroot.com/gerard/pdf/P10.pdf), plus parts of TigerBeetle's [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), adapted to each language.

**Status:** the rules and the AGENTS.md generator are done, for Zig. The analyser is next. See [PLAN.md](PLAN.md).

## Layout

| Path                       | What it is                                                                          |
| -------------------------- | ----------------------------------------------------------------------------------- |
| `rules/registry.toml`      | Every rule and suggestion: ID, title, fix hint, how each language checks it, limits |
| `rules/core.md`            | The rules for every language                                                        |
| `rules/zig.md`             | What Zig adds: examples, Zig specifics, tools, version notes                        |
| `docs/AGENTS.zig.md`       | The generated AGENTS.md for Zig projects; a test fails if it's stale                |
| `docs/power-of-ten-zig.md` | An explainer: how each of the ten rules maps to Zig                                 |
| `src/`                     | guardian itself, in Rust                                                            |
| `legacy/zig/`              | The old zig-guardrails template, kept as the source for porting its checks          |

## Use

```bash
cargo install --path .
guardian agents zig > AGENTS.md
```

`guardian agents <language>` prints that language's AGENTS.md: `core.md` merged with the language's file, with titles, limits, commands and tables filled from the registry. To change a rule, edit `rules/`, then regenerate:

```bash
cargo run -q -- agents zig > docs/AGENTS.zig.md
```

## Rule IDs

An ID means one thing in every language and is never reused. Rules are R1–R25 and suggestions S1–S23. A language that doesn't have an entry leaves it out: Zig has no R21 (undefined behavior) or R23 (headers), which C needs.
