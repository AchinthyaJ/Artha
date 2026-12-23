# Artha

Artha is a general-purpose systems programming language targeting operating systems, desktop software, game engines, AI infrastructure, and low-level systems.

## Primary Engineering Targets

*(Targets — not yet achieved or guaranteed.)*

- **Compile time:** at least 4× faster clean release compilation than `rustc` on equivalent workloads
- **Runtime performance:** within 1% of optimized Rust, or faster, on comparable workloads
- **Safety:** memory safety without mandatory garbage collection (mutable value semantics + non-escaping projections, `ADR-006`)
- **Freestanding:** no mandatory runtime, OS, or allocator dependency

Prototype target: **December 29, 2026**. Evaluation target: **January 20, 2027**.

## Status

Core architectural decisions (`ADR-001`–`ADR-012`, `ADR-014`, `ADR-015`) are **`ACCEPTED`**. The **vertical-slice native compiler prototype** is **`IMPLEMENTED`** (all 12 stages, Day-1 `--timings`, bounded parser recursion, LLVM 23.1.5 C API lowering with `LLVMVerifyModule`, `AIR` verifier, `mold 3.0.0` linking, scalar/control-flow/`extern "C"`/`inout` exclusivity, differential parity vs `rustc`). Structs, enums, `match`, generics (`[T]`/`::[T]`), non-escaping views (`Slice`/`MutSlice`/`Str`), and full `std` remain in progress.

## Documentation Index

Start with [AGENTS.md](AGENTS.md) for mandatory contributor/agent rules.

- [docs/SPEC.md](docs/SPEC.md) — Language specification, EBNF grammar, MVS semantics, evaluation order, UB rules
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — 12-stage compiler pipeline and 6-crate workspace design
- [docs/MEMORY_MODEL.md](docs/MEMORY_MODEL.md) — Mutable value semantics, projections, explicit moves, aliasing, unsafe
- [docs/TYPE_SYSTEM.md](docs/TYPE_SYSTEM.md) — Type representation, inference, `[T]`/`::[T]` generics, mono dedup, layout
- [docs/IR.md](docs/IR.md) — `HIR` and `AIR` (SSA CFG), verifier, caching, worked lowerings
- [docs/CODEGEN.md](docs/CODEGEN.md) — LLVM 23 C API backend (verified), pass strategy, deferred Cranelift
- [docs/PERFORMANCE.md](docs/PERFORMANCE.md) — Per-stage profiling, provisional budgets, incremental caching
- [docs/BENCHMARKS.md](docs/BENCHMARKS.md) — Dual-track (Cargo + controlled `rustc`) benchmark methodology (B1–B9)
- [docs/ABI.md](docs/ABI.md) — System V AMD64 ABI, MVS lowering, layouts, mangling, C FFI, ELF64 linking
- [docs/STDLIB.md](docs/STDLIB.md) — Layered `core`/`alloc`/`sys`/`std` library architecture
- [docs/TESTING.md](docs/TESTING.md) — Testing pyramid, MVS negative tests, LLVM/AIR verification, differential & fuzz tests
- [docs/ROADMAP.md](docs/ROADMAP.md) — Milestones from Dec 23, 2026 through post-Jan 20, 2027
- [docs/DECISIONS.md](docs/DECISIONS.md) — Architectural Decision Records (ADR-001 to ADR-015)

## Legacy v0.1

The previous Artha v0.1 bytecode VM (`artha-core`, `artha-cli`, `artha-stdlib`, docs, and earlier `src/`) is preserved intact on git branch `legacy-v0.1` and tag `v0.1-legacy` (`5355e21`). Untracked v0.1 demos are archived under `legacy/demos/`.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE).
