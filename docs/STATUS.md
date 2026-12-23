# Artha implementation status

**December 23, 2026 · `arthac 0.2.0-dev` · x86-64 Linux**

**Artha can compile and run native programs, including the complete [player example](../tests/run/player.artha).** The December 29 prototype still has correctness and validation work open. Two reproducible issues affect ordinary programs. A conditional assignment can leave a variable uninitialized, and `continue` can stall a counted loop. The January 20 performance goals remain unverified on this build.

This audit covers the **local working tree** on `main` at `e538cc5`, including uncommitted changes and new files. That commit alone does not contain everything tested here.

## What the numbers measure

| Check | Result | Scope |
|---|---:|---|
| Offline release build | **6 of 6 crates** | All workspace crates built. [Cargo.lock](../Cargo.lock) lists zero external Rust packages. Native code generation still needs LLVM and a linker. |
| Workspace tests | **38 passed, 0 failed, 0 ignored** | Rust test functions, including integration tests. A single function can exercise many Artha programs. |
| Player example | **4 of 4 modes** | `dev`, `lean`, `o2` and `o3` produced identical expected output for `Alex` with IR verification enabled. |
| Benchmark families with sources or a generator | **4 of 9** | B1, B2, B6 and B9 have initial workloads. B2 contributes two sizes. |
| Current benchmark inputs that compile | **0 of 5** | All five Artha inputs failed with `E0014` before code generation. No current speed or runtime ratio follows from these checks. |

The [roadmap](ROADMAP.md) defines milestones with different sizes and overlapping requirements. It supplies no weighted list of all tasks. An overall completion percentage would therefore be arbitrary. The counts above each have a specific denominator.

## What works in the player example

**`IMPLEMENTED`** — The root `test.artha` matched the [regression fixture](../tests/run/player.artha) byte for byte during this audit. No source edits were required.

| Operation | Verified behavior |
|---|---|
| Read the player | `import artha.core` resolves. `input("Enter player name: ")` prints and flushes the prompt, then reads UTF-8 input. |
| Construct the value | `Player(name: name)` retains the immutable name. Defaults set level to 1, XP to 0 and `health:i16` to 100. |
| Apply four rewards | `int[]` holds 25, 50, 75 and 100. Iteration calls `gain_xp(inout self, int amount)`. The loop, compound assignments and `self.level++` update the same player. |
| Display the result | The two level-up messages report levels 2 and 3. `display(self)` interpolates fields and prints the name, level 3, health 100 and `XP: 50/100`. |

The [seven CLI tests](../crates/artha-cli/tests/player.rs) also exercise long names, Unicode, embedded NUL bytes, CRLF, EOF, string lifetime, array growth and bounds, invalid UTF-8, ownership errors and diagnostic locations.

## Language coverage

The rows follow the twelve decisions in [ADR-017](DECISIONS.md#adr-017-artha-v02-type-first-beginner-friendly-syntax--human-readable-diagnostics-supersedes-adr-016). [ADR-018](DECISIONS.md#adr-018--hosted-strings-interpolated-output-and-integer-arrays) defines the hosted subset. Each column applies only to the behavior named in it. `ACCEPTED` means the design is ratified. `DEFERRED` marks work explicitly outside the current subset.

| ADR-017 area | `IMPLEMENTED` in this build | Remaining scope or observed limit |
|---|---|---|
| 1. Blocks | Indentation, colons, comments and interpolation braces. | `ACCEPTED` map literal syntax reaches the checker, which rejects it with `E0412`. |
| 2. Declarations | Type-first locals, width overrides, local constants, inferred bindings and direct uninitialized-read errors. | `ACCEPTED` definite initialization is incomplete across branches. Referencing a top-level `const int MAX = 42` failed with `E0425`. |
| 3. Functions | Explicit results such as `fn int add(int a, int b):`, void functions, recursion with explicit types and C declarations. | `ACCEPTED` value-return inference is incomplete. Omitting `int` before `add` caused `E0308` on `return a + b`. |
| 4. Control flow | Parenthesized conditions, `while`, `loop`, count, stepped and collection loops. `for i in (1, 7, i += 2)` printed 1, 3 and 5. | `ACCEPTED` counted-loop updates on `continue` have a confirmed defect. The growable-array loop passes its separate regression test. |
| 5. Collections | Fixed arrays, nested reads, checked slices, `int[]` literals, growth, `add`, `clear`, `contains`, `.length`, checked reads and local iteration. | `DEFERRED` growable element types beyond `int`/`i32` (`E0412`), indexed writes (`E0608`) and `remove` (`E0599`). |
| 6. Structs and enums | Named construction, defaults, inline methods, `impl`, receiver modes, payload enums and exhaustive matching. | `ACCEPTED` ownership restrictions apply. Fixed arrays of owning elements lack general drop support. |
| 7. I/O and conversions | `input()`, prompted input, `output(...)`, and numeric `as` casts. | `ACCEPTED` checked conversion functions are incomplete. `int(3.5)` and `str(42)` both returned `E0425`. |
| 8. Imports | Local and standard-library modules, circular import deduplication and matching C declarations. | `ACCEPTED` alias resolution is missing. `import mathlib as m` parsed, then `m.hidden()` failed with `E0425`. |
| 9. Generics and hosted types | Explicit `::[T]`, generic structs and methods, deduplicated instantiations, immutable `str` and interpolation in `output`. | `ACCEPTED` generic inference failed for `id(42)`. `interface` and `try` report `E0099`. `Map` and `Set` remain outstanding. Standalone interpolation is `DEFERRED` (`E0412`). |
| 10. Visibility and aliases | The parser records `pub` and `type` declarations. | `ACCEPTED` private-by-default access is unenforced in the import probe. Using `type Score = i32` as a local type failed with `E0412`. |
| 11. Ownership and safety | Explicit moves, borrowed parameters, exclusivity checks, non-escaping slices, drop flags, owned field replacement and unsafe pointer gates. | `ACCEPTED` safety goals remain open. See the initialization defect below. Shared string owners are single-threaded. Thread-safe sharing is `DEFERRED`. |
| 12. Diagnostics | Source spans, readable errors, `--verbose-errors` and machine-readable timing output. | `ACCEPTED` CLI diagnostic JSON is missing. `--diagnostics-json` exited 2 as an unknown flag. `--timings-json` reports performance data only. |

### Confirmed correctness gaps

**`ACCEPTED` requirements with failing probes.** These are manual checks outside the 38 passing tests. Each snippet is a separate file.

**1. Definite initialization.** The compiler should report `E0381`. It accepted this example with `--verify-ir`. The emitted AIR reaches a load along the false branch without a preceding store. The audit inspected the AIR without running the binary.

```artha
fn main():
    int n
    if(false):
        n = 7
    output(n)
```

**2. Counted-loop progress.** The expected output is 0 followed by 2. The development binary timed out after two seconds. AIR jumps from `continue` to the condition, skipping the increment at `i == 1`.

```artha
fn main():
    for i in (3):
        if(i == 1):
            continue
        output(i)
```

**3. Unenforced declarations.** A struct declared with `implements Unknown` compiled without a corresponding interface. A separate module could call an imported function declared without `pub`. Neither declaration currently supplies the promised check.

## Compiler, libraries and tests

| Evidence | Passed | What it exercises |
|---|---:|---|
| [Syntax unit tests](../crates/artha-syntax/src/lib.rs) | 5 | Source locations, interning, lexing, parser depth and v0.2 syntax |
| [LLVM backend](../crates/artha-cg-llvm/src/) | 2 | ELF64 emission and System V AMD64 argument classification |
| [Driver timing test](../crates/artha-driver/src/timings.rs) | 1 | Stage timing and peak memory accounting |
| [Driver integration tests](../crates/artha-driver/tests/) | 23 | Native execution, Rust differential output, C interoperability, semantic errors, ownership, generics, modules and parallel code generation |
| [CLI integration tests](../crates/artha-cli/tests/player.rs) | 7 | Hosted values, player behavior, diagnostics and cleanup |
| **Total** | **38** | The semantic analysis and IR crates are exercised through integration tests. Both reported zero standalone unit tests. |

- **`IMPLEMENTED` native pipeline.** The [driver](../crates/artha-driver/src/lib.rs) loads imports, parses source, checks types and ownership, lowers HIR to AIR, verifies it, emits LLVM objects and links executables. `--verify-ir` enables AIR and LLVM verification in release builds. The LLVM smoke test emitted a 528-byte ELF64 object.
- **`IMPLEMENTED` library subset.** [Option and Result](../stdlib/artha/core/option.artha), [Box](../stdlib/artha/alloc/box.artha), [Vec](../stdlib/artha/alloc/vec.artha) and [monotonic time](../stdlib/artha/std/time.artha) have source modules. The [hosted prelude](../crates/artha-driver/src/prelude/) supplies strings, line input and growable integers. The presence of `Result` does not imply `try` support.
- **`PROPOSED` validation work.** The test count does not establish the roadmap's full fuzzing, differential, verifier or sanitizer coverage. The audit did not run a million-input fuzz campaign or a fresh full sanitizer suite.

## Performance and milestone readiness

The [benchmark plan](BENCHMARKS.md) calls for both Cargo and controlled `rustc` comparisons. The current toolchain uses **Artha LLVM 23.1.5** and **rustc 1.98.1 with LLVM 22.1.8**. The checks below tested Artha source compatibility only.

| Family | Source availability | Result with `--opt=o3 --verify-ir` |
|---|---|---|
| B1, B6, B9 | `IMPLEMENTED` initial [workloads](../benchmarks/workloads/) | All three failed on old parameter syntax at line 5, `E0014`. |
| B2 | `IMPLEMENTED` [generator](../benchmarks/gen_multimod.py) | Both 20 × 70 and 100 × 70 builds failed on `fn main() -> i32:`, `E0014`. |
| B3, B4, B5, B7, B8 | `PROPOSED` | No paired workloads for generic-heavy code, threading, memory churn, SIMD or file scanning. |

| Roadmap target | Evidence and remaining work |
|---|---|
| Dec 29 · native prototype | `IMPLEMENTED` native execution and the player example. `ACCEPTED` safety and control-flow requirements still have the failures above. |
| Dec 30–Jan 5 · measurement | `IMPLEMENTED` timing counters and dual-track harness. The workload sources need a syntax migration and fresh checksum comparisons. |
| Jan 6–12 · optimization | `IMPLEMENTED` parallel LLVM code generation. Frontend parallelism, AIR optimization passes and incremental caches remain `PROPOSED`. |
| Jan 13–20 · evaluation | `ACCEPTED` goals of ≥4× clean release compilation speed and ≤1.01× Rust runtime remain unverified. The historical [README measurements](../README.md) predate this syntax migration. |
| After Jan 20 · ecosystem | `DEFERRED` additional targets, Cranelift, full debug info, language server, formatter, package manager and self-hosting. |

## Reproduce the checks

Run from the repository root with the [documented toolchain](../AGENTS.md). The first block supplies `Alex` as input and should pass.

```sh
cargo test --workspace --offline
cargo build --release --offline -p artha-cli
target/release/arthac --smoke-llvm
for mode in dev lean o2 o3; do
    printf 'Alex\n' | target/release/arthac tests/run/player.artha \
        --opt="$mode" --verify-ir --run -o "target/player-$mode"
done
```

To reproduce the benchmark compilation failures without changing the checked-in workloads, run the following in Bash. It creates a temporary directory and checks every input independently.

```bash
work=$(mktemp -d)
python3 benchmarks/gen_multimod.py "$work/b2_10k" --mods 20 --fns 70
python3 benchmarks/gen_multimod.py "$work/b2_50k" --mods 100 --fns 70
for src in benchmarks/workloads/*/main.artha "$work"/b2_*/main.artha; do
    echo "$src"
    target/release/arthac "$src" --opt=o3 --verify-ir --verbose-errors \
        -o "$work/program" || echo "Compilation failed for $src"
done
```
