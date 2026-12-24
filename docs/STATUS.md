# Artha implementation status

**December 24, 2026 · `arthac 0.2.0` · x86-64 Linux**

**`artha.core` passed a full language/compiler audit and the workspace now passes 53 tests (0 failed, 0 ignored).** The compiler builds offline with zero external Cargo dependencies, passes AIR and LLVM verification across all four optimization modes, and runs the complete [player example](../tests/run/player.artha). The previously reported definite-initialization and counted-loop `continue` bugs are fixed, along with 18 additional soundness, precedence/edge-case, parsing, formatting, and diagnostic defects uncovered during the Dec 24 audit.

## What the numbers measure

| Check | Result | Scope |
|---|---:|---|
| Offline release build | **6 of 6 crates** | All workspace crates built. [Cargo.lock](../Cargo.lock) lists zero external Rust packages. Native code generation still needs LLVM 23 and a linker. |
| Workspace tests | **53 passed, 0 failed, 0 ignored** | Rust unit and integration tests, including `core_audit` (6 suites covering 40+ edge cases and regressions). |
| Player example | **4 of 4 modes** | `dev`, `lean`, `o2` and `o3` produce identical expected output for `Alex` with `--verify-ir`. |
| Benchmark families with sources or a generator | **4 of 9** | B1, B2, B6 and B9 have initial workloads. B2 contributes two sizes. |
| Current benchmark inputs that compile | **5 of 5** | All five passed IR verification and matched the output of both optimized Rust builds. See the [comparison](RUST_COMPARISON.md). |

## What was fixed in the December 24 `artha.core` audit

Verified by [core_audit.rs](../crates/artha-driver/tests/core_audit.rs) across `dev`, `lean`, `o2`, and `o3` with `--verify-ir`:

| Area | Bug found | Fix applied |
|---|---|---|
| Signed division/remainder | `i8`/`i32`/`i64` `MIN / -1` and `MIN % -1` raised `SIGFPE` in `Dev` and produced LLVM UB garbage in `o3`. | `Dev` emits a clean `llvm.trap` branch in `artha-ir`; release modes guard with a branchless `select` (`MIN` / `0`, zero UB). |
| Comparisons & `%` | `float % float`, `struct == struct`, `array == array`, payload `enum == enum`, and `slice == slice` leaked `LLVMVerifyModule` errors. | `artha-sema` rejects unsupported comparisons and float `%` cleanly with `E0369`. |
| Compound indexed assignment | `a[next(c)] += 5` and `a[next(c)]++` evaluated the index expression twice (reading one slot and writing another). | `artha-sema` binds non-trivial index expressions to a temporary local once before reading and writing. |
| Growable array indexing | `xs[4294967296i64]` silently truncated to `i32` and read `xs[0]`. | `__get`/`__set` in `prelude/ints.artha` take `i64`; out-of-range indices abort loudly. |
| Generics + `type`/`const` | `mono.rs` dropped top-level `type` aliases and `const` declarations whenever generics/stdlib were used, and blamed `stdlib/` spans for private type aliases. | `monomorphize` preserves and rewrites `type_aliases` and `consts`, and attaches caller instantiation spans to substituted type parameters. |
| Constant folding | Negative signed `const` `/` and `%` ran unsigned `u128` ops; `u8` underflow, `i8` overflow, div-by-zero, and shift `>= width` folded silently; `bool`/comparison ops failed to fold. | `eval_const_expr` performs width-aware signed ops, checks overflow/underflow/div-zero/shift bounds (`E0008`), and folds comparisons and `and`/`or`. |
| `for` loop validation | `for i in (0, 3, j++):` ignored the mismatched step variable; `for i in (0, 3, i += -1):` looped forever. | `artha-sema` enforces `step.var == var` and rejects negative signed literal step amounts (`E0308`). |
| `char` & `float` formatting | `output('A')` and `output("ch={'é'}")` printed decimal code points (`65`, `233`); `str(1e16)` printed `"inf"`. | `output` formats `char` via `$str_from_char` (UTF-8); `__str_from_f64` handles IEEE `nan`/`inf`/`-inf` and uses scientific notation outside `[1e-4, 1e15)`. |
| Strict string parsing | `int("9999999999999999999999999")`, `i8("999")`, `uint(" -1")`, and leading-whitespace/hex float strings silently returned garbage or truncated values. | Pure-Artha exact overflow-checked `__parse_i64`/`__parse_u64`, hardened `__parse_f64`, and narrow integer range checks in `checked_convert` abort loudly on invalid/out-of-range input. |
| Interpolated strings & parser | `\xNN` escapes failed in interpolated strings; char literals containing `}` closed interpolation early; array lengths and match int patterns silently truncated/swallowed overflow. | `split_interp_str` supports `\xNN` and skips quoted literals inside `{...}`; parser reports `E0006`/`E0008` on overflow. |
| AIR verifier & SysV ABI | Same-width integer casts (`u64 as i64`) triggered a false-positive `AIR` return-type mismatch; `DirectKind::Two` coercion didn't zero-init padding. | Added `same_bit_repr` in `verify.rs`; zero-initialized `pair_ty` temp allocas in `artha-cg-llvm`. |

All 27 PEMDAS/precedence/associativity and short-circuit expressions in `core_audit.rs` match [SPEC.md §7](SPEC.md#operator-precedence-highest-to-lowest-implemented).

## Language coverage

| ADR-017 / ADR-018 area | `IMPLEMENTED` in this build | Remaining scope or observed limit |
|---|---|---|
| Blocks & syntax | Indentation, colons, comments, `\xNN` and interpolation escapes, nested `}` in char literals. | `ACCEPTED` map literal syntax is parsed and rejected with `E0412`. |
| Declarations | Type-first locals, width overrides, top-level `const` with signed/bool/comparison folding, `type` aliases (including with generics/stdlib), definite initialization across branches and loops. | `DEFERRED` comptime evaluation beyond primitive folding (`ADR-013`). |
| Functions | Explicit return types, non-recursive return inference, recursion with explicit types, `extern "C"` declarations. | Recursive/mutual-recursive functions require explicit return types by design. |
| Control flow | Parenthesized `if`/`elif`/`else`/`while`/`match`, `loop`, counted/stepped/collection `for` with step-var and negative-step checks, `continue` advancing step. | — |
| Collections | Fixed arrays, nested reads, checked slices, growable arrays (`int[]` and generic `T[]` for Copy elements), `add`, `remove`, `clear`, `contains`, `.length`, checked `i64` reads/writes, single-eval compound indexed assign. | `DEFERRED` growable arrays of owning (`Drop`) elements (`E0412`), `Map`/`Set`. |
| Structs and enums | Named construction, defaults, inline methods, `impl`, receiver modes, payload enums, exhaustive `match`, `==`/`!=` on unit-only enums. | `ACCEPTED` fixed arrays of owning elements lack general array drop support. |
| I/O and conversions | `input()`/`input(prompt)`, `output(...)` (including UTF-8 `char` and interpolation), `as` casts, overflow-checked `int`/`uint`/`i8`..`i64`/`u8`..`u64`/`float`/`str` conversions. | `DEFERRED` standalone interpolated string expressions (`E0412`). |
| Imports & visibility | Local and `stdlib/` modules, module aliases (`import m as a`), private-by-default visibility (`pub`), circular import deduplication. | `ACCEPTED` full `interface` bounds enforcement remains open (`E0099` for `interface` decls). |
| Generics & ownership | `[T]` inference + `::[T]` fallback, deduplicated mono, `Option`/`Result`/`Box`/`Vec`/`time`/`fs`/`net`/`bytes` stdlib foundations, explicit `move`, exclusivity, non-escaping slices, drop flags, `unsafe:` gates. | `DEFERRED` `try` propagation, `Send`/`Sync` threading, atomic `str` sharing. |
| Diagnostics | Plain-English errors, source spans, hints, `--verbose-errors`. | `ACCEPTED` CLI `--diagnostics-json` flag not yet wired (`DiagSink::render_with_opts` already supports JSON). |

## Release readiness checklist (`artha.core` v0.2.0)

- [x] Full `artha.core` language/compiler audit completed (syntax, sema, MVS, mono, AIR, opt, verifier, LLVM 23 codegen, prelude, `stdlib/artha/core/`).
- [x] All 53 workspace tests pass (`cargo test --workspace --offline`).
- [x] Release binary built offline (`cargo build --release --offline -p artha-cli`) and installed at `~/.local/bin/arthac` (symlinked to `target/release/arthac` so `stdlib/` auto-resolves from any directory).
- [x] `player.artha` verified across `dev`, `lean`, `o2`, and `o3` with `--verify-ir`.
- [x] Authoritative specs updated ([SPEC.md](SPEC.md), [DECISIONS.md](DECISIONS.md), [STATUS.md](STATUS.md), [README.md](../README.md)).
- [x] Version bump (`0.2.0-dev` → `0.2.0`).
- [ ] CI dry-run (`workflow_dispatch`) verification, git tag `v0.2.0`, and publication.
- [ ] `--diagnostics-json` CLI flag and `Map`/`Set`/`interface`/`try` (post-`artha.core` milestones).

## Reproduce the checks

```sh
cargo test --workspace --offline
cargo build --release --offline -p artha-cli
arthac --smoke-llvm
for mode in dev lean o2 o3; do
    printf 'Alex\n' | arthac tests/run/player.artha \
        --opt="$mode" --verify-ir --run -o "target/player-$mode"
done
```
