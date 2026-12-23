# Compiler Performance Engineering (`PERFORMANCE.md`)

> **Status:** `ACCEPTED` methodology and engineering rules (`ADR-004`, `ADR-012`, `ADR-015`). Day-1 `--timings` and parallel multi-CGU codegen (`std::thread::scope`, up to 12 threads, `--cgu=<n>`) are **`IMPLEMENTED`**; measured `b2_50k` (`57,005` LOC, `o3`) baseline (2026-12-23, Artha LLVM 23.1.5 vs `rustc 1.98.1` LLVM 22.1.8): frontend `361.2 ms` (7.3%), parallel LLVM `4,333.9 ms` (87.5%), `mold` link `69.4 ms` (1.4%), total `4,953.9 ms` (`2.22×` Track B / `3.33×` Track A, RSS `292 MiB`). Remaining numeric budgets stay **`PROPOSED`**.
> Cross-references: [ARCHITECTURE.md](ARCHITECTURE.md), [CODEGEN.md](CODEGEN.md), [BENCHMARKS.md](BENCHMARKS.md), [DECISIONS.md](DECISIONS.md).

---

## 1. Four Distinct Build Modes

Always measure, cache, and report these four modes **separately** — never mix them:

| Mode | Optimization | Backend (`ADR-004`) | Cache State | Primary Goal |
|---|---|---|---|---|
| **Clean dev** | `default<O0>` / `FastISel` | LLVM 23 C API (Cranelift `DEFERRED`) | Empty | Fast edit/compile loop |
| **Clean release** | Tuned `lean`/`O2`/`O3` | LLVM 23 C API | Empty | **≥ 4× faster than `rustc` release** + **≤ 1% runtime gap** |
| **Incremental dev** | `default<O0>` / `FastISel` | LLVM 23 C API | Warm, 1-file edit | Sub-100–250 ms rebuild loop |
| **Incremental release** | Tuned `lean`/`O2`/`O3` | LLVM 23 C API | Warm, 1-file edit | Rebuild only affected CGUs |

**Hard rule (`ACCEPTED`):** Never compare Artha dev runtime against `rustc -O3`, or Artha dev compile time against `rustc` release compile time. Track both Cargo-default and controlled `rustc` baselines per [BENCHMARKS.md](BENCHMARKS.md) (`ADR-015`).

---

## 2. Per-Stage Profiling Strategy (`PROPOSED`)

- Built-in `--timings` flag (zero external deps; `std::time::Instant` + Linux `getrusage` for CPU time & `ru_maxrss` peak memory).
- Metrics per run: wall time (ms), user+sys CPU (ms), CPU utilization (`cpu / wall`), peak RSS (MiB, `RUSAGE_SELF` + `RUSAGE_CHILDREN`), source bytes, tokens, AST/`HIR` nodes, `AIR` pre-opt/post-opt insts, raw vs deduplicated generic instantiations (`ADR-012`), CGUs emitted, `.o` & final binary bytes.
- Outputs human table + JSONL (handwritten `format!`, zero `serde`).
- Deep profiling when over budget: `perf record`/`perf stat` and `dhat`/`heaptrack`.

---

## 3. Provisional Stage Budgets (Clean Release Target, `PROPOSED`)

Provisional target for a ~50 KLOC Artha equivalent where `rustc 1.98.1` clean release takes `T_rust`: **`T_artha ≤ 0.25 × T_rust`**.

| Stage | Provisional Share of Artha Total | Provisional Throughput / Ceiling | Key Lever |
|---|---|---|---|
| 1. Source load | < 2% | > 1 GB/s (cached page cache) | Single read / `mmap` > 1 MiB |
| 2. Lexing | < 3% | > 500 MB/s single-thread | 256-entry lookup table, no `String` alloc |
| 3. Parsing + 4. AST | < 5% | > 200 MB/s single-thread | Arena bump alloc, `::[T]` LL(1), no backtrack |
| 5. Name resolution | < 4% | > 1M nodes/s | `Symbol(u32)`, flat hash, parallel decl pass |
| 6. Type checking | < 7% | Near-linear `O(N · α(N))` | Explicit signatures, `TypeFlags`, no lifetimes |
| 7. HIR lowering | < 3% | > 500K nodes/s | Single pass; free AST immediately |
| 8. MVS safety check | < 4% | Per-function inline bitsets | Option B hypothesized fast (unmeasured until benchmarked!) |
| 9. AIR build + mono + verify | < 6% | Demand-driven dedup (`ADR-012`) | Skip unreachable generics; parallel per fn |
| 10. AIR optimization | < 8% | Bounded iterations | Shrink IR 2–5× before LLVM 23 sees it |
| 11. Backend codegen (**LLVM 23**) | **50–55%** (primary risk!) | Parallel CGUs | **Dominant cost** — lean IR + tuned `PassBuilder` |
| 12. Linking (`mold 3.0.0`) | < 4% | Single-digit to ~50 ms | Parallel ELF linking |

**Note on deferring Cranelift (`ADR-004`):** Because LLVM 23 runs in **both** dev and release modes, expect higher fixed startup cost in clean dev builds (~20–80 ms per process for `libLLVM-23.so` init / `TargetMachine` creation). Measure this explicitly in Milestone 2; un-defer `artha-cg-clif` if dev iteration suffers!

**Memory budget (`PROPOSED`):** Target peak RSS **≤ 50% of `rustc`** (≤ 100 MiB small projects, < 1 GiB for 100 KLOC). Drop `TokenStream` → `AST` → `HIR` aggressively as each stage completes.

---

## 4. Parallel Compilation & Work Partitioning (`PROPOSED`)

Enabled in Milestone 3 **after** single-threaded baseline profiling:
1. File-parallel: Read → Lex → Parse → Decl collect (`std::thread::scope`, 12 logical CPUs).
2. Function-parallel: Typecheck → HIR → MVS check → `AIR` build.
3. CGU-parallel: Partition `AIR` into `min(cores, max(1, total_insts / 10_000))` LPT-balanced CGUs; independent thread-local `LlvmContext` + `TargetMachine` per CGU.
4. `mold 3.0.0` internally multithreaded linking.

---

## 5. Incremental Compilation & Cache Invalidation (`PROPOSED`, post-Dec 29)

- **Module interface hash:** Public signatures, `ParamMode`, struct/enum layouts, `const` values, generic template bodies. Body-only private non-generic edits skip downstream modules entirely.
- **Per-CGU `.o` cache:** Keyed by canonical `AIR` + `TargetSpec` + `OptConfig` + `LLVM` version (`23.1.5`) + compiler version.
- Provide `--no-cache` and `--clean-cache` for benchmark hygiene.
- Salsa-style fine-grained queries remain `DEFERRED`.

---

## 6. Monomorphization & Pass Scheduling (`ADR-012`)

- **Demand-driven canonical deduplication only** for Dec 29 – Jan 20 (layout-level sharing and erased generics `DEFERRED`).
- Benchmark `--llvm-passes=o0|lean|o2|o3` empirically after `AIR` opts shrink the IR, verifying runtime stays ≤ 1.01× of Rust before adopting any pruned pass string.

---

## 7. Avoiding Redundant Allocations & Copies

- Zero `String` allocation on success paths (`Symbol(u32)` + byte slices).
- Reuse thread-local scratch buffers (`Vec::clear()` keeps capacity).
- Zero IR serialization on cold clean builds.
- Link `arthac` itself with `mold 3.0.0` (test compiler PGO/LTO post-Jan 20).

---

## 8. Performance Regression Gates (`PROPOSED`)

- Clean compile wall time (median, N ≥ 9): warn > **+3%**, fail > **+5%**.
- Peak RSS: warn > **+5%**, fail > **+10%**.
- Runtime (median): warn > **+1.0%**, fail > **+1.5%** vs prior Artha baseline (and > **+1.0%** vs Rust parity claim).
- Re-run if variance (IQR/median) > 3%.
