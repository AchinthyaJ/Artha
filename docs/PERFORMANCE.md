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

---

## 9. Stdlib Expansion Optimization Results (2026-12-30)

> **Toolchain disclosure:** Artha uses `libLLVM-23.so` (`23.1.5`) + `clang 23.1.5` + `mold 3.0.0`. Comparisons use `rustc 1.98.1` (`48a229cea`, embedded LLVM `22.1.8`) and `clang 23.1.5` on Linux `x86_64` (Intel i7-10850H, 12 logical CPUs, `powersave` governor). Cold clean builds use `--no-cache` (`ARTHA_NO_CACHE=1`).

### Implemented Optimizations
- **Transitive HIR reachability & dead-code elimination** (`IMPLEMENTED`): `artha_ir::lower_hir_with_overflow` computes reachable functions (roots: `entry_fn` and non-extern `#[no_mangle]`; edges: `Call`, `FnAddr`, struct/enum `drop_fn`) prior to AIR lowering, AIR optimization, and LLVM codegen, with dense `FuncId` remapping (preserved untouched when `entry_fn` is `None` for `--emit-obj`).
- **Selective native shim & system library linking** (`IMPLEMENTED`): `Ast::file_link_libs` + `HirProgram::extern_files` ensure `#[link(native = ...)]` and `#[link(name = ...)]` are compiled/linked only if a reachable `extern "C"` declaration from that file survives DCE.
- **Content-addressed native shim & CGU `.o` cache** (`IMPLEMENTED`, `crates/artha-driver/src/cache.rs`): handwritten FIPS 180-4 SHA-256 keys (compiler version, clang/LLVM version, target triple/CPU/features, opt level, sanitizer flags, source/header bytes, symbol-name-keyed AIR), atomic temp-rename writes, ELF64 magic validation with corrupt-entry recovery, opt-out via `--no-cache` / `ARTHA_NO_CACHE=1`, and cache hit/miss counters in `--timings` / `--timings-json`.
- **Direct POSIX clock/pid lowering** (`IMPLEMENTED`): `artha.time` (`Instant`/`SystemTime`) and `artha.collections` (`SipKey.seeded`) invoke libc `clock_gettime`/`getpid` directly instead of pulling in the 1,414-line `artha_sys_linux.c` shim (~241 ms saved on cold builds).
- **CGU heuristic** (`IMPLEMENTED`): stays at 1 CGU when `n_def < 32 || total_insts < 4000`, splitting larger programs across parallel CGUs.
- **Stdlib hot paths** (`IMPLEMENTED`): bulk pointer copies and stack digit formatting in `StringBuilder` (`artha.string`); `realloc(0)` instead of `calloc` for uninspected `keys`/`hashes` plus `with_capacity` and initial cap 64 in `HashMapU64`/`HashMapStr` (`artha.collections`); zero-allocation inline integer parsing, unescaped run bulk-copy, fast `skip_ws`, and arena pre-reservation in `artha.json`; direct-into-`out` chunked reads in `artha.fs::read_bytes`; bulk copies in `BufReader` (`artha.io`).

### Compiler Time Before vs After (Clean `--opt=o3`, 3 compile trials / 7 run trials)

| Workload | Baseline Cold | Post-Opt Cold (`--no-cache`) | Warm Cached | `rustc -O3` | `clang -O3` | Peak RSS (Cold) | Binary Size |
|---|---:|---:|---:|---:|---:|---:|---:|
| `math_dot_1m` | 351.6 ms | **52.9 ms** (6.6×) | 32.7 ms | 95.4 ms | 63.9 ms | 67.4 MiB | 9,600 B |
| `string_build_100k` | 415.8 ms | **62.7 ms** (6.6×) | 32.3 ms | 79.2 ms | 54.1 ms | 69.3 MiB | 9,952 B |
| `hashmap_u64_100k` | 403.1 ms | **63.8 ms** (6.3×) | 36.6 ms | 212.4 ms | — | 70.6 MiB | 12,096 B |
| `json_parse_1k` | 565.5 ms | **273.4 ms** (2.1×) | 51.5 ms | — | — | 79.8 MiB | 31,536 B |
| `gzip_roundtrip_1m` | 1,688.3 ms | **119.4 ms** (14.1×) | 44.7 ms | — | — | 71.5 MiB (was 1,178 MiB) | 14,328 B |
| `unused import artha.compress` | ~1,680 ms | **36.2 ms** (46×) | — | — | — | 65.1 MiB (was 1,174 MiB) | 8,096 B |

### Runtime Inner Execution (Median of 7 trials, `--opt=o3`, checksums match)

| Workload | Artha Baseline | Artha Post-Opt | Rust (`-O3`) | C (`-O3`) | Ratio vs Rust |
|---|---:|---:|---:|---:|---:|
| `math_dot_1m` | 1.845 ms | **1.368 ms** | 1.920 ms | 1.337 ms | **0.71× (faster)** |
| `string_build_100k` | 8.211 ms | **1.335 ms** | 3.020 ms | 4.674 ms | **0.44× (faster)** |
| `hashmap_u64_100k` | 16.171 ms (wall) | **6.021 ms** (wall 7.653 ms) | 5.733 ms | — | **1.05× (+5%)** |
| `json_parse_1k` | 4.439 ms | **1.312 ms** | — | — | — |
| `gzip_roundtrip_1m` | 1.400 ms | **0.647 ms** | — | — | — |

### Original B1/B6/B9 Benchmarks (`ARTHA_NO_CACHE=1`, true cold clean vs Track B `rustc` / Track A Cargo)

| Workload | Artha Cold | Track B / A | Warm Cached | Artha Runtime | vs Track B / A |
|---|---:|---:|---:|---:|---:|
| `b1_nbody_primes` | 74.8 ms | 1.50× / 1.80× | 40.7 ms | 32.5 ms | **0.968× / 0.947×** |
| `b6_datastructs` | 90.0 ms | 1.50× / 1.84× | 38.6 ms | 4.2 ms | **0.959× / 0.928×** |
| `b9_voxel_bench` | 64.6 ms | 1.63× / 1.79× | 36.9 ms | 2.7 ms | **0.960× / 0.823×** |

### Remaining Quantified Bottlenecks
- **4× clean release compile target NOT yet reached on small single-file programs:** fixed per-process costs (LLVM 23 `default<O3>` pass setup ~23–42 ms + `clang`/`mold` driver invocation ~21–27 ms) keep cold builds at `52–90 ms` vs `rustc`'s `79–135 ms` (`1.5×–3.3×` faster cold; `2.8×–5.8×` faster warm).
- **`json_parse_1k` cold LLVM time (230.9 ms):** LLVM `default<O3>` optimizes the 776-inst `parse_value` CFG and emitted JSON helpers heavily (even with 2 CGUs, `cgu=0` takes ~173 ms).
- **`hashmap_u64_100k` runtime (+5% vs Rust):** separate `states`/`keys`/`vals` arrays (vs `hashbrown`'s packed SIMD control bytes + entries) and `mmap`/`munmap` on ≥2 MiB rehash buffers account for the remaining ~0.29 ms gap.
- **`artha_sys_linux.c` cold compile (~241 ms):** programs that genuinely call FS/process/net/thread APIs still pay a one-time cold compile of the 1,414-line POSIX shim (warm builds hit the content-addressed cache in <1 ms). Splitting `artha_sys_linux.c` per subsystem (`fs`, `net`, `thread`, `proc`) is a clear follow-up win.
