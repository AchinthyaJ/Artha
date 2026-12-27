# Artha implementation status

**December 27, 2026 · `arthac 0.2.0` (`foundation/v0.3`) · x86-64 Linux**

**Phase A (Memory Safety & Resource Management) is verified on `foundation/v0.3` with 61 workspace tests (0 failed, 0 ignored), direct Artha-code ASan/UBSan/TSan support (`--sanitize=address|undefined|thread`), automatic enum payload drop glue, reverse-order struct field drop, ZST safety, checked allocation (`try_new`/`try_with_capacity`/`try_reserve`/`try_push`), non-`Copy` ownership-transferring `Vec[T]`/`Box[T]`/`__Grow[T]`, `LD_PRELOAD` OOM injection tests, and `MSG_NOSIGNAL`/RAII socket wrappers.**

Previously reported baseline numbers from `v0.2.0` (`32f42b3`) remain documented in the sections below. Note: Aurora Phase 0 audit files and ArthaGFX example repositories are not accessible in this environment; compatibility checks against them are pending.

## Phase D verified fixes (`foundation/v0.3`)

Verified by [phase_d_errors.rs](../crates/artha-driver/tests/phase_d_errors.rs) (3 suites) and all 67 workspace tests:

- **Prefix `try expr` error propagation:** Parsed as prefix unary (`parse_expr(21)`) and lowered in `artha-sema` to exhaustive `HirExprKind::Match` with early `return` for both `Result[T, E]` (enforcing matching error types) and `Option[T]`. Rejects invalid operands, mismatched error types, and non-`Result`/non-`Option` return types with plain-English `E0308` diagnostics. Preserves reverse-order `Drop` cleanup on early return.
- **Value-producing `match` bug fix:** `artha-ir` previously discarded arm tail values and emitted `ConstUnit` for `HirExprKind::Match`. Fixed to store arm values into a result local before arm-scope drops and load it at `end_bb`.
- **Checked, locale-independent parsing (`stdlib/artha/parse.artha`):** Added `ParseError` (`Empty`, `InvalidSyntax`, `Overflow`, `Underflow`), `parse_error_message`, `parse_i64`, `parse_i32`, `parse_u64`, `parse_u32`, `parse_bool`, and pure-Artha finite decimal `parse_f64` (zero `strtod`, rejects `nan`/`inf`/`0x`/whitespace/overflow without aborting).
- **Contextual error helpers:** Added `io_error_message` (`artha.fs`) and `net_error_message` (`artha.net`).

---

## Phase G verified fixes (`foundation/v0.3`)

Verified by [phase_g_modules.rs](../crates/artha-driver/tests/phase_g_modules.rs) (3 multi-file suites) and all 64 workspace tests:

- **`FileId`-scoped module symbol tables:** Replaced flat global `HashMap<Symbol, ...>` tables in `artha-sema` with `ModuleEnv` (`local_*`, `pub_*`, `bare_imports`, `selective_imports`, `aliases`, `mono_structs`/`mono_enums`, `extern_fns`). Independent modules may now define identical private function, struct, enum, const, and type-alias names without `E0428` collisions; colliding LLVM symbol names are deterministically mangled as `__artha_m<file_id>_<name>`.
- **Already-visited module `FileId` bug fix:** `load_module_graph` in `artha-driver` now caches canonical path -> `FileId` across diamond/circular/aliased imports instead of allocating duplicate `FileId`s on revisit.
- **Selective imports & aliases:** Added `import mod (foo, bar as baz)` syntax in `artha-syntax` with eager validation (`E0603` private item, `E0432` missing item). Module aliases (`import mod as m`) isolate `m.fn(...)` and `m.CONST` cleanly without leaking type aliases unqualified into the importer.
- **Ambiguity rejection:** Bare imports exporting the same `pub` symbol now fail with `E0659` instead of `E0428` at declaration time.
- **Per-argument `mono.rs` spans:** `request_type_with_spans` preserves defining-module spans for concrete library arguments (e.g., `AllocError` inside `Result[Self, AllocError]`) while preserving caller spans for substituted generic parameters.

---

## Phase A verified fixes (`foundation/v0.3`)

Verified by [phase_a_safety.rs](../crates/artha-driver/tests/phase_a_safety.rs) (8 tests, including ASan+LSan execution and `LD_PRELOAD` OOM injection):

- **Checked allocation & OOM recovery:** `Vec[T]` (`try_with_capacity`, `try_reserve`, `try_push`), `Box[T]` (`try_new`), `__Grow[T]`, `prelude/str.artha`, and `fs.artha` guard byte-size calculations against `isize::MAX` overflow and check `malloc`/`realloc` for `NULL` without overwriting live pointers on failure.
- **Non-`Copy` / `Drop` collections:** Added `drop_in_place::[T]`, `ptr_read::[T]`, `needs_drop::[T]`, and `is_copy::[T]`. `Vec[T]`, `Box[T]`, and `__Grow[T]` safely support `Drop` elements (`push`, `pop`, `remove`, `swap_remove`, `set`, `swap`, `clear`, `into_inner`, reverse-order `drop`). Raw-pointer dereference `*p` requires `Copy` (`E0401`, deferred on `is_mono_instance` methods until reachable). Fixed `Option`/`Result` variant construction ignoring `a.is_move` and `check_call_with_sig` ignoring `UnaryOp::Move` on `sink self` receivers.
- **Automatic destruction fixes:** `artha-ir` now drops struct fields in reverse declaration order (`MEMORY_MODEL.md §2.7`), generates automatic enum payload drop glue (removing the `E0099` blocker on `Option[Drop]`/`Result[Drop, E]`), registers deferred-init `Drop` locals so they drop on exit, and drops `match` arm `Drop` bindings at arm scope exit.
- **Enum ABI & ZST safety:** `sysv.rs` and `artha-cg-llvm` pass `enums` into `layout_of_all` and classify enums inside structs consistently with `LayoutCache`. ZST struct/array fields map to `[0 x i8]` in LLVM IR with null-value guards on stores/loads/GEPs.
- **OS resource safety:** `artha.net` checks `setsockopt` return values, passes `MSG_NOSIGNAL` (`0x4000`) to `send` to avoid `SIGPIPE` process kills, and adds RAII `TcpListener`/`TcpStream` structs with `Drop`. `artha.fs` checks `ferror(f)` in `read_into`.
- **Direct Artha sanitizer support (`--sanitize=address|undefined|thread`):**
  - `address`: attaches `sanitize_address` and runs LLVM 23 `asan` pass **before** optimization passes, linking with `clang -fsanitize=address`. Verified to catch Artha heap-buffer-overflow.
  - `undefined`: forces `OverflowMode::Trap` across all opt levels (`dev`/`lean`/`o2`/`o3`) and links with `clang -fsanitize=undefined`. Verified to trap `i32` overflow at `-O2`.
  - `thread`: attaches `sanitize_thread` and runs `tsan-module`, linking with `clang -fsanitize=thread`. Verified on smoke test; full data-race stress testing awaits Phase H concurrency.
  - `address` + `thread` is rejected loudly (incompatible shadow memory). `msan` is unsupported on this LLVM 23 Linux host (`opt -passes=msan` aborts with `unsupported operating system`).

---

## Previous `v0.2.0` (`artha.core`) summary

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
