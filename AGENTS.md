# AGENTS.md

Mandatory engineering rules and authoritative index for all developers and AI coding agents working on **Artha**.

## 1. Mission & Engineering Targets

Artha is a general-purpose systems programming language intended for operating systems, desktop software, game engines, AI infrastructure, and low-level systems.

Primary engineering targets (targets, **not** guaranteed outcomes):
- **Compile time:** ≥ 4× faster clean release compilation than `rustc` on equivalent benchmark workloads (evaluated by January 20, 2027).
- **Runtime performance:** within 1% of optimized Rust, or faster, on comparable workloads (evaluated by January 20, 2027).
- **Safety:** memory safety without mandatory garbage collection, via mutable value semantics and non-escaping projections (`ADR-006`).
- **Prototype date:** functional native compiler prototype by December 29, 2026.

Core native compiler pipeline is `IMPLEMENTED` on `main` (`3312160`, migrating from `ADR-016` to `ADR-017`). The historical bytecode VM lives exclusively on git branch `legacy-v0.1` and tag `v0.1-legacy` (`5355e21`).

## 2. Authoritative Specification Index

All documents use the status vocabulary defined in Section 3. Cross-reference these files rather than duplicating rules.

| Document | Scope |
|---|---|
| [docs/SPEC.md](docs/SPEC.md) | Language syntax, grammar (EBNF), MVS semantics, evaluation order, UB rules |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 12-stage compiler pipeline, 6 active crates, data structures, parallelism, caching |
| [docs/MEMORY_MODEL.md](docs/MEMORY_MODEL.md) | Mutable value semantics, projections, explicit moves, aliasing, concurrency, unsafe |
| [docs/TYPE_SYSTEM.md](docs/TYPE_SYSTEM.md) | Type representation, inference, `[T]`/`::[T]` generics, mono dedup, layout, complexity |
| [docs/IR.md](docs/IR.md) | `HIR` and `AIR` (SSA CFG), verification, caching, worked lowerings |
| [docs/CODEGEN.md](docs/CODEGEN.md) | LLVM 23 C API priority, verified symbols, pass strategy, deferred Cranelift |
| [docs/PERFORMANCE.md](docs/PERFORMANCE.md) | Compiler profiling, provisional stage budgets, incremental builds, regression gates |
| [docs/BENCHMARKS.md](docs/BENCHMARKS.md) | Dual-track (Cargo + controlled `rustc`) reproducible benchmark methodology (B1–B9) |
| [docs/ABI.md](docs/ABI.md) | Calling conventions, MVS param lowering, layout, mangling, C FFI, ELF64 linking |
| [docs/STDLIB.md](docs/STDLIB.md) | Layered `core`/`alloc`/`sys`/`std` design with zero mandatory runtime |
| [docs/TESTING.md](docs/TESTING.md) | Unit, negative type/MVS, IR/LLVM verifier, ABI, differential, fuzz, perf tests |
| [docs/ROADMAP.md](docs/ROADMAP.md) | Milestones from Dec 23, 2026 through post-Jan 20, 2027 |
| [docs/PORTABILITY.md](docs/PORTABILITY.md) | Host/target separation, ABI/linker/cache boundaries, stdlib audit, Windows prereqs |
| [docs/DECISIONS.md](docs/DECISIONS.md) | Architectural Decision Records (ADR-001 through ADR-019) |

## 3. Specification Status Vocabulary

Every feature, rule, and decision MUST carry one of these tags consistently across all docs:

- `IMPLEMENTED` — built, tested, and working on `main` (append `(legacy-v0.1 only)` if it only exists in the archived VM).
- `ACCEPTED` — ratified baseline decision (changeable only via a superseding ADR in `docs/DECISIONS.md`).
- `PROPOSED` — recommended engineering design pending explicit approval.
- `UNRESOLVED` — open foundational question; **agents MUST NOT silently pick an answer** when implementing code blocked on it.
- `DEFERRED` — explicitly out of scope for the Dec 29 prototype / Jan 20 evaluation.

## 4. Mandatory Architecture Rules & Conventions

1. **Host language & layout (ADR-001, ADR-011):** Compiler implementation starts in Rust (`rustc 1.98.1`), linked with `mold 3.0.0` (fallback `ld.lld`). Keep the crate graph shallow and flat (6 active crates initially; `artha-cg-clif` is `DEFERRED`). Isolate all LLVM C API FFI strictly inside `artha-cg-llvm` so `artha-syntax`, `artha-sema`, and `artha-ir` remain completely backend-independent.
2. **No premature IR layers or abstractions:** Stick to the pipeline in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) (`Source -> Tokens -> AST -> HIR -> AIR -> Backend IR -> Object -> Link`). Introducing a new IR, query engine framework, or plugin trait requires an ADR showing concrete benefit.
3. **Data-oriented compiler internals:** Prefer contiguous `Vec` pools, typed indices (`u32` IDs), arena allocation, and interned `Symbol(u32)` over `Rc<RefCell<...>>`, `Box<dyn ...>`, per-node `String`, or `HashMap<String, ...>` on hot paths.
4. **Zero mandatory runtime:** Compiled Artha binaries must not force a GC, async runtime, HTTP client, SQLite, or JSON library.
5. **No hidden legacy coupling:** Never modify or delete `legacy-v0.1`, `v0.1-legacy`, or `LICENSE`. Do not commit build outputs (`/target`), benchmark artifacts (`/benchmarks/bin/`, `/benchmarks/results/`), or `*.db*` files. Keep `LAW_OF_CHILDREN.md` in `.gitignore`.
6. **Current phase discipline:** Do not write compiler implementation code until the finalized implementation plan is explicitly approved.

## 5. Rules Against Incomplete or Misleading Work

- **No placeholders or silent stubs:** `todo!()`, `unimplemented!()`, hardcoded return values, swallowed errors, or silently skipped semantic checks are **prohibited** on any code path claimed to be complete. A missing feature must fail loudly with an explicit diagnostic referencing the unsupported construct.
- **Never present `PROPOSED`, `UNRESOLVED`, or `DEFERRED` features as `IMPLEMENTED`.**
- **Never weaken safety or omit bounds/validity checks to improve benchmark numbers.** If an unchecked fast path exists, it must be explicit `unsafe` or statically proven redundant by the optimizer/verifier.
- **Never compare unoptimized Artha builds against optimized Rust builds** (or vice versa), and always disclose the LLVM version delta (`libLLVM-23.so` 23.1.5 vs `rustc 1.98.1`'s LLVM 22.1.8).

## 6. Dependency Selection Criteria

Before adding any external dependency to the compiler or runtime, verify and record in the PR/ADR:
1. It does not violate the clean-build time budget or peak memory budget.
2. It is strictly necessary (prefer ~50–200 lines of handwritten code for lexing, parsing, arenas, interning, bitsets, small CLI parsing, and direct `extern "C"` LLVM C API bindings rather than pulling heavy proc-macro trees or wrapper crates).
3. **Banned from compiler core:** `serde`/`serde_json`, `clap` derive macros (hand-parse CLI flags), `ureq`, `rusqlite`, `libloading` (unless dynamically loading plugins is ratified).
4. License compatibility with Apache-2.0.
5. Reproducibility and offline/hermetic build viability.

## 7. Unsafe Code Policy

- **In the Rust compiler host:** `#![deny(unsafe_code)]` at crate level by default. Exceptions (`artha-cg-llvm` C API FFI bindings, arena bump pointer internals, `mmap` source loading) require isolated modules, a `// SAFETY:` comment stating every invariant, and targeted Miri/ASAN or integration tests.
- **In Artha user/stdlib code:** `unsafe` blocks must be minimal, explicitly annotated, and document the exact precondition required to avoid undefined behavior per [docs/MEMORY_MODEL.md](docs/MEMORY_MODEL.md) and [docs/SPEC.md](docs/SPEC.md).

## 8. Semantic Preservation & Testing Requirements

- Every compiler change must preserve documented semantics in [docs/SPEC.md](docs/SPEC.md), [docs/TYPE_SYSTEM.md](docs/TYPE_SYSTEM.md), [docs/MEMORY_MODEL.md](docs/MEMORY_MODEL.md), and [docs/ABI.md](docs/ABI.md).
- Changes affecting lexing, parsing, types, MVS checking, IR lowering, or codegen MUST include:
  - Positive **and** negative tests (error code + span assertions, zero compiler panics).
  - `AIR` verifier checks (`verify_function`) **and** `LLVMVerifyModule` enabled in debug and test builds.
  - Differential output checks against the Rust reference implementation when touching semantics or optimizations.
  - Regression tests for every fixed bug (never delete a failing test to make CI green).
- See [docs/TESTING.md](docs/TESTING.md) for the full test matrix.

## 9. Profiling & Performance Regression Prevention

- **Profile before optimizing.** Never apply speculative micro-optimizations (custom allocators, SIMD lexers, lock-free queues, parallel passes) without a measured hotspot from per-stage compiler timing (`--timings`), `perf`, or heap profiling (`dhat`/`heaptrack`).
- Every performance-oriented PR must report **before/after raw measurements** (wall time, CPU time, peak RSS, binary size) on both benchmark tracks per [docs/PERFORMANCE.md](docs/PERFORMANCE.md) and [docs/BENCHMARKS.md](docs/BENCHMARKS.md).
- Report regressions honestly; do not cherry-pick workloads or silently drop failing benchmarks.

## 10. Documentation Update Rules

Any change that alters syntax, types, IR opcodes, ABI layout, CLI flags, dependencies, performance budgets, or milestone scope MUST update the corresponding authoritative doc(s) and `docs/DECISIONS.md` in the **same change**. Stale documentation is a bug.

## 11. Resolving Conflicting Architectural Decisions

When two docs or requirements conflict:
1. Priority order: **Correctness & Soundness** > **Explicit Human Decisions (`ACCEPTED` ADRs)** > **Measured Evidence** > **Simplicity / Compile Speed** > **Convenience**.
2. Stop implementing the conflicting piece immediately.
3. Document both options, concrete trade-offs, and impact on the 4× compile / 1% runtime targets in a new draft entry in [docs/DECISIONS.md](docs/DECISIONS.md) marked `UNRESOLVED`.
4. Escalate to the project owner before modifying an `ACCEPTED` decision.

## 12. Definition of Completion (Feature Checklist)

A feature is **not complete** until all items hold:
- [ ] Matches `ACCEPTED` spec (or ADR updated if design shifted); no `UNRESOLVED` blockers guessed.
- [ ] No placeholders, panics on invalid user input, or silent miscompilations.
- [ ] Positive, negative, `AIR`-verifier, and `LLVMVerifyModule` tests pass; differential check passes where applicable.
- [ ] Compiler stage timings and peak RSS measured (no unexplained regression beyond [docs/PERFORMANCE.md](docs/PERFORMANCE.md) thresholds).
- [ ] Documentation status updated (e.g., `PROPOSED` → `IMPLEMENTED`) only after tests pass.
- [ ] `git status` clean of unintended artifacts (`target/`, `*.db`, scratch binaries).

## 13. Local Environment Facts (Verified 2026-12-23)

- **Host:** Intel Core i7-10850H @ 2.70 GHz (`x86_64`), 12 logical CPUs, 30 GiB RAM, Linux.
- **Rust:** `rustc 1.98.1` (`48a229cea`, `2026-09-01`, embedded **LLVM 22.1.8**), `cargo 1.98.1`.
- **LLVM/Clang:** `clang 23.1.5`, `llvm-config 23.1.5` (`host-target`: `x86_64-pc-linux-gnu`, `--libnames`: `libLLVM-23.so`, `--ldflags`: `-L/usr/lib`), `/usr/lib/libLLVM.so.23.1` (147 MiB, `@@LLVM_23.1` C API symbols verified), `/usr/include/llvm-c/{Core,Target,TargetMachine,Analysis,DebugInfo,Transforms/PassBuilder}.h`.
- **Linkers:** `mold 3.0.0`, `lld` (`ld.lld`), `ld`.
- **Other:** `gcc`, `python3`, `git`. Not installed: `hyperfine`, `nasm`, `cranelift`.
