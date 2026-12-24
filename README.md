# Artha

Artha is a general-purpose systems programming language targeting operating systems, desktop software, game engines, AI infrastructure, and low-level systems.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/AchinthyaJ/Artha/main/install.sh | sh
```

`install.sh` prefers a verified prebuilt **x86-64 Linux** release (built on Ubuntu 22.04, `glibc >= 2.35`, static LLVM 23.1.5 + `libstdc++`/`libgcc`) and falls back to building from source (`--from-source` or `ARTHA_BUILD_FROM_SOURCE=1`).

Remaining runtime dependencies for linking compiled programs: `clang`, a linker (`mold`, `ld.lld`, or `ld`), and system C library headers (`libc6-dev` / `glibc-devel` / `glibc`). No Rust toolchain or LLVM dev headers are needed for prebuilt installs. See [docs/INSTALL.md](docs/INSTALL.md) for distro commands, overrides, archive contents, and release verification.

Verify with:

```sh
arthac --version
arthac --smoke-llvm
```

## Primary Engineering Targets

*(Targets — not yet achieved or guaranteed.)*

- **Compile time:** at least 4× faster clean release compilation than `rustc` on equivalent workloads
- **Runtime performance:** within 1% of optimized Rust, or faster, on comparable workloads
- **Safety:** memory safety without mandatory garbage collection (mutable value semantics + non-escaping projections, `ADR-006`)
- **Freestanding:** no mandatory runtime, OS, or allocator dependency

Prototype target: **December 29, 2026**. Evaluation target: **January 20, 2027**.

## Status

**[Implementation status and known gaps](docs/STATUS.md)** · December 24, 2026

The local v0.2 build passes **53 workspace tests** (including the full `artha.core` audit in `core_audit.rs`). The player example runs in all four optimization modes with `--verify-ir`, and the previously reported definite-initialization, counted-loop `continue`, signed `MIN / -1`, compound index double-evaluation, `const`/type-alias + generics, and strict parsing/formatting bugs are fixed.

**[Artha vs Rust benchmarks](docs/RUST_COMPARISON.md)** · All five optimized workloads produced matching output. Median clean build speedups ranged from **1.42× to 2.13×** against controlled `rustc` and **1.77× to 2.25×** against standard Cargo. The 4× target remains open. Artha used LLVM 23.1.5 and rustc 1.98.1 used LLVM 22.1.8.

### Run the player example (`IMPLEMENTED`, ADR-018)

```sh
cargo run --offline -p artha-cli -- tests/run/player.artha --run --verify-ir -o target/player
```

This example uses `input`, owned `str` fields, interpolated `output`, and an `int[]` reward loop. See [the supported subset](docs/SPEC.md#hosted-adr-017-subset-implemented-adr-018).

### Current `IMPLEMENTED` Compiler Status (`arthac 0.2.0`)
- 6-crate offline Rust workspace (`artha-syntax`, `artha-sema`, `artha-ir`, `artha-cg-llvm`, `artha-driver`, `artha-cli`), linked with `mold 3.0.0`, zero external Cargo dependencies.
- Day-1 `--timings` / `--timings-json` per-stage profiler (wall, CPU via `getrusage`, peak RSS, counters).
- End-to-end native compilation through LLVM 23.1.5 C API (`LLVMVerifyModule` + `AIR` verifier), `panic=abort` (`nounwind`), conservative alias attributes (no unproved `noalias`/`readonly`), bounded parser recursion (`MAX_PARSE_DEPTH = 256`), and resource limits.
- Primitives, `i32`/`f64` literal defaults, Python-style indentation (`:` + spaces, no `{}` or `;`, **`ADR-017`**), type-first locals and `x = val` (mutable) / `const x = val` (immutable), `and`/`or`/`not` (plus `&&`/`||`/`!`), `Point(x: 1, y: 2)` struct literals, `if`/`elif`/`else`, `while`/`loop`/`for..in`, `extern "C"` gated by `unsafe`, `#[no_mangle]`, signature-driven `inout` exclusivity checks (`E0412`), checked div-by-zero traps, differential parity vs `rustc`.
- Structs (`#[repr(C)]` & `#[repr(artha)]` reordering), `LayoutCache`, recursive struct cycle detection (`E0072`), `--emit-obj`, and **exact SysV AMD64 aggregate classification** verified bidirectionally against `clang -O2` (including ASan/UBSan).
- Built-in `output(...)` and `input()`, checked integer overflow & shift traps in `Dev` (wrapping/masked in release), fixed arrays `T[N]` / `[v; N]` with bounds traps (including `s.arr[i] = v`), `enum` with payloads + exhaustive `match` (`E0510`), and non-escaping `Slice[T]` / `MutSlice[T]` views (`E0410`/`E0411`/`E0384`, bounds traps).
- `unsafe`-gated raw pointers (`*p`, `*p = v`, `addr_of`/`addr_of_mut`, `p.add`/`p.offset`, `p.is_null`, ptr/int casts), unified `struct`/`enum`/array recursive cycle detection (`E0072`), `extern "C"` payload-enum/slice rejection (`E0099`), saturating `float as int` (`llvm.fptosi.sat`/`llvm.fptoui.sat`), and `MIN` negated integer literals (masked `LLVMConstInt`).
- Inherent `impl` blocks (`self`/`inout self`/`sink self`, `Self`, associated `Type.new`), deterministic `Drop` (reverse declaration order, nested struct fields, `bool` drop flags for conditional moves & loops, `E0040`/`E0185`/`E0099`), and explicit `move` enforcement on non-`Copy` values (`E0401`).
- Demand-driven, canonical-deduplicated generics (`[T]`, `::[T]`, `impl[T]`, `MAX_MONO_DEPTH = 128` / `E0275`, `E0107`, `mono_raw`/`mono_dedup` counters), `size_of::[T]()` / `align_of::[T]()`, and call-site `byval`/`sret` + zero-init `MakeEnum` soundness fixes (supports heap-backed `Box[T]`, `Vec[T]`, `Option[T]`).
- Multi-file `import` (`Ast::merge_from`, canonical-path circular dedup, matching `extern "C"` dedup, `E0030`/`E0428`) and minimal pure-Artha `stdlib/artha/` (`core/option`, `alloc/box`, `alloc/vec`, `std/time`).
- Dual-track benchmark harness (`benchmarks/run.py`, `benchmarks/gen_multimod.py`, workloads `b1_nbody_primes`, `b6_datastructs`, `b9_voxel_bench`, `b2_10k`, `b2_50k`) with SHA-256 checks and LLVM 23.1.5 vs 22.1.8 disclosure; entry-block `alloca` hoisting, exact `eb_ty` zero-init, zero-copy `LoadLocalElem`, and `InsertValue` `MakeStruct`.
- Parallel multi-CGU LLVM 23 codegen (`std::thread::scope`, up to 12 logical CPUs, `--cgu=<n>`, internal linkage `.str.*`, lazy per-CGU callee declarations, `ARTHA_CG_TIMING=1` sub-stage timers).

### Historical baseline before the v0.2 syntax migration (i7-10850H 6C/12T, `powersave`, `o3` parity; Artha LLVM 23.1.5 vs `rustc 1.98.1` LLVM 22.1.8)

These results describe an earlier build. The [current comparison](docs/RUST_COMPARISON.md) uses matched code generation settings and checks all three executables.

- `b1_nbody_primes`: compile `216.0 ms` (`1.59×` vs Track B / `2.17×` vs Track A); runtime `115.2 ms` (`0.977×` vs Track B / `1.058×` vs Track A)
- `b6_datastructs`: compile `294.7 ms` (`1.19×` / `1.68×`); runtime `16.2 ms` (`0.921×` / `0.912×`)
- `b9_voxel_bench`: compile `173.4 ms` (`1.75×` / `2.42×`); runtime `8.7 ms` (`0.835×` / `0.918×`)
- `b2_10k` (11.4 KLOC): compile `1,043.2 ms` (`2.23×` / `2.68×`); runtime `2.0 ms` (`0.784×`)
- `b2_50k` (57.0 KLOC): compile `4,953.9 ms` (`2.22×` / `3.33×` vs Cargo `16.5 s`, frontend `361 ms`, LLVM `4,334 ms`, RSS `292 MiB`); runtime `2.4 ms` (`0.793×`)

*Note:* The historical build fell short of the 4× clean-release compile target at `o3` (`2.22×` Track B / `3.33×` Track A on `b2_50k`); `--opt=lean` compiles `5.08×`/`5.92×` faster on `b2_50k` but is **not** runtime-equivalent on loops (`3.44×` slower on `b9_voxel_bench`).

*Still unimplemented (`PROPOSED`/`DEFERRED`):* `AIR` optimization passes & custom `O3`-parity LLVM pass tuning, incremental module/CGU `.o` cache, `interface` bounds, `Send`/`Sync` + threads, `HashMap`/FS/net, and workloads B3/B4/B5/B7/B8.

## Documentation Index

Start with [AGENTS.md](AGENTS.md) for mandatory contributor/agent rules.

- [docs/STATUS.md](docs/STATUS.md) — Verified implementation, known defects, benchmark readiness and reproduction steps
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
- [docs/DECISIONS.md](docs/DECISIONS.md) — Architectural Decision Records (ADR-001 to ADR-018)

## Legacy v0.1

The previous Artha v0.1 bytecode VM (`artha-core`, `artha-cli`, `artha-stdlib`, docs, and earlier `src/`) is preserved intact on git branch `legacy-v0.1` and tag `v0.1-legacy` (`5355e21`). Untracked v0.1 demos are archived under `legacy/demos/`.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE).
