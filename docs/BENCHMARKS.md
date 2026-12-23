# Benchmarking Methodology (`BENCHMARKS.md`)

> **Status:** **`ACCEPTED` (ADR-015)** dual-track methodology. `benchmarks/run.py`, `benchmarks/gen_multimod.py`, and workloads **B1** (`b1_nbody_primes`), **B2** (two generated sizes), **B6** (`b6_datastructs`), and **B9** (`b9_voxel_bench`) are **`IMPLEMENTED`**; B3, B4, B5, B7, B8 remain `PROPOSED`.
> **`IMPLEMENTED` v0.2 migration** · The three kernels and both generated sizes now use type-first syntax. See the [local Artha and Rust measurements](RUST_COMPARISON.md) for results and limits.
> Cross-references: [PERFORMANCE.md](PERFORMANCE.md), [CODEGEN.md](CODEGEN.md), [TESTING.md](TESTING.md), [DECISIONS.md](DECISIONS.md).

---

## 1. Two Mandatory Benchmark Tracks (`ACCEPTED`, ADR-015)

Every workload in B1–B9 is measured and reported under **both** tracks — never conflate them:

| Track | Rust Baseline Command / Profile | Purpose |
|---|---|---|
| **Track A: Standard Cargo Release** | Unmodified `cargo build --release` defaults (`opt-level=3`, `codegen-units=16`, `lto=false`, `panic=unwind`, default linker, standard `Cargo.toml`) | Realistic out-of-the-box experience for Rust developers |
| **Track B: Controlled Equivalent-Semantics** | Direct `rustc 1.98.1` (and/or matched Cargo profile) with exact parity flags: `-C opt-level=3 -C panic=abort -C linker=clang -C link-arg=-fuse-ld=mold`, matched `codegen-units`, matched `lto` (`off` vs `thin`), matched `target-cpu` (`x86-64` vs `x86-64-v3`/`native` as separate rows!), identical safety checks | Isolates true compiler, IR, MVS, and codegen engineering speed |

**Also report dev comparison separately:** Artha `--dev` (`LLVM -O0` / `FastISel`) vs `rustc -C opt-level=0 -C panic=abort -C link-arg=-fuse-ld=mold` (`cargo build`).

---

## 2. Non-Negotiable Fairness & Disclosure Rules (`ACCEPTED`)

1. **Equivalent algorithms & safety:** Same algorithm, data layout, wrapping/trap semantics, and bounds checks (never strip bounds checks in Artha unless proven redundant by Artha's optimizer!).
2. **LLVM version delta disclosure (mandatory!):**
   - `rustc 1.98.1` embeds **LLVM 22.1.8**.
   - Artha links system **`libLLVM-23.so` (LLVM 23.1.5)**.
   - Every report header MUST print both LLVM versions explicitly and note that 1–2% runtime or compile-time differences on individual loops may partially reflect LLVM 23 vs LLVM 22.
3. **Identical hardware & OS:** Intel Core i7-10850H @ 2.70 GHz (12 logical CPUs), 30 GiB RAM, Linux `x86_64`, idle system, logged scaling governor.
4. **Cold vs warm caches separate:**
   - Cold clean: delete Artha cache & `target/`/`incremental/`; fresh process.
   - Warm incremental: measure (a) leaf private body edit, (b) internal helper edit, (c) public interface signature edit separately.
5. **Dependency compilation accounting:** Report **both** (a) end-to-end clean build including all non-stdlib dependencies and (b) workspace-only compile time.
6. **Subprocess symmetry:** Time **both** Artha and Rust executables identically (never repeat `legacy/demos/compare_benchmarks.py`'s bug of timing subprocess spawn for Artha against in-process `perf_counter` for Python!).
7. **Raw data disclosure:** Publish all raw samples, median, mean, min, max, p95, and IQR — never hide a losing workload behind a geometric mean!

---

## 3. Benchmark Workloads (B1–B9)

Paired `benchmarks/workloads/<name>/main.artha` + `main.rs` (`Cargo.toml` for Track A) with identical stdout checksums:

| # | Workload | Category | What It Stresses |
|---|---|---|---|
| B1 | `nbody_primes` | Numerical computation | Tight scalar/FP loops, integer div/mod, regalloc, loop opts |
| B2 | `multimod_50k` | Large multi-module project | 100 generated modules (~50 KLOC): lex/parse/resolve/typecheck/CGU parallelism/link |
| B3 | `generic_heavy` | Generic-heavy code | `[T]`/`::[T]` `Vec`, `HashMap`, sorting, nested wrappers (tests ADR-012 demand-driven canonical dedup vs mono bloat!) |
| B4 | `mt_workqueue` | Multithreading | Parallel sum / queue across 12 threads, atomics/mutex, `Send`/`Sync` |
| B5 | `mem_churn` | Memory-intensive ops | `Arena`/`Vec`/`Box` alloc + dealloc throughput, cache locality, drop glue |
| B6 | `datastructs` | Data structures | BST / flat open-address hash map / radix sort (bounds checks, layout) |
| B7 | `simd_dot` | SIMD | `f32` dot product / mat-vec multiply (auto-vec vs explicit SIMD) |
| B8 | `file_scan` | File processing | Buffered read, line split, byte count/hash over deterministic 64 MiB file |
| B9 | `voxel_bench` | Voxel-engine workload | 32³/64³ chunk grid: greedy meshing, face culling, neighbor lookup, ray-DDA, AoS vs SoA |

**Initial subset (Dec 30 – Jan 5):** B1, B2 (10 KLOC → 50 KLOC), B6, B9 kernel. Add B3, B4, B5, B7, B8 as language features land.

---

## 4. Measurement Protocol (`PROPOSED`)

- **Runner:** `benchmarks/run.py` (Python 3 stdlib; `hyperfine` is not installed).
- **Warmup & repetitions:**
  - Compile: 1 warmup (OS page cache) + **N = 9** measured runs.
  - Runtime: 2 warmups + **N = 15** (< 1 s) or **N = 7** (≥ 1 s).
- **Mandatory correctness check:** SHA-256 / exact stdout + exit code match before recording timing. Any mismatch marks the workload `FAILED`.
- **Mandatory metadata logged per JSONL record:** timestamp, git SHA, `artha --version`, `rustc -vV` (incl. LLVM 22.1.8), `llvm-config --version` (23.1.5), `mold --version`, exact CLI flags, `opt-level`, `lto`, `codegen-units`, `panic` mode, `target-cpu`, linker config, dependency count/time vs workspace-only time, CPU model, governor, wall/user/sys ms, peak RSS KiB, `.o` & binary bytes, Artha `--timings` breakdown.
- **Statistics:** Compile speedup = `median(rustc) / median(artha)` (target ≥ 4.0×); runtime ratio = `median(artha) / median(rustc)` (target ≤ 1.01×); bootstrap 95% CI with fixed RNG seed.

---

### Running the five inputs

**`IMPLEMENTED`** — From the repository root, use fresh generated projects outside the workspace. The runner changes build order between rounds and uses separate temporary targets. No compiler build time is included in the workload timings.

```bash
cargo build --release --offline -p artha-cli
work=$(mktemp -d)
python3 benchmarks/gen_multimod.py "$work/b2_10k" --mods 20 --fns 70
python3 benchmarks/gen_multimod.py "$work/b2_50k" --mods 100 --fns 70
python3 -u benchmarks/run.py --artha-opt o3 --compile-reps 9 --run-reps 15 \
    --extra-dir "$work/b2_10k" --extra-dir "$work/b2_50k"
```

For a separate development run use `--artha-opt dev` in the last command. Each run writes JSONL under `benchmarks/results/`. An unsuccessful compile or output mismatch produces a failure record and a nonzero runner exit. Exclude failed rows from ratios and disclose them in the report.

The controlled compilers use one code generation unit per small workload and up to 12 on generated projects, limited by CPU affinity. Controlled Rust explicitly disables LTO. Cargo runs from a fresh directory with an isolated `CARGO_HOME` to avoid inheriting the compiler project's linker override. Its default profile remains separate from the controlled baseline.

The runner records byte-level output hashes and checks the exit status and exact output in every warmup and measured execution. On Linux, `wait4` supplies user time, system time and peak RSS per invocation. For very small executables, RSS may reflect the inherited process image before `exec`. Use the build figures for compiler memory comparisons.

---

## 5. Regression Thresholds

| Metric | Warning | Fail / Block |
|---|---|---|
| Compile time (median) | > +3% vs baseline | > +5% vs baseline |
| Peak RSS | > +5% vs baseline | > +10% vs baseline |
| Runtime (median) | > +1.0% vs baseline | > +1.5% vs baseline |
| Correctness checksum | — | Any mismatch |
| 4× / 1% claims | — | Report per-workload gaps honestly; never obscure losers |
