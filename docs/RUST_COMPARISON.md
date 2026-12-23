# Artha vs Rust · December 23, 2026

For the newer compiler based on `05d558d`, see the [runtime comparison with longer workloads](RUNTIME_COMPARISON.md). The measurements below use `a52c274`.

**Artha 0.2.0-dev with LLVM 23.1.5 · rustc 1.98.1 with LLVM 22.1.8 · x86-64 Linux**

**Artha built all five optimized workloads in less wall time.** The measured speedups were **1.42–2.13×** against controlled rustc and **1.77–2.25×** against default Cargo. None reached 4×. The 57,005-line project took 3.35 s versus 6.09 s for rustc. Artha used more aggregate CPU time for that build (27.0 vs 15.0 CPU-seconds), and about half the peak RSS (294 vs 595 MiB). LLVM accounted for 91.5% of its internal build time.

**Execution results were closer.** On the three computational workloads, Artha took 2.5–5.2% less time at the median than controlled Rust. Of those three, only voxel face culling had a 95% interval entirely below parity. All five medians met the runtime threshold in this run. The uncertainty on B1 and B6 still allows a slowdown greater than 1%.

The five release workloads produced identical stdout and successful exit codes across Artha, controlled Rust and default Cargo. These are four of the nine planned benchmark families. The two generated projects test compilation at different scales.

## Optimized release

Times are medians. Larger build speedups favor Artha. Smaller execution ratios favor Artha. The project targets at least **4.00×** for builds and at most **1.01×** for execution relative to controlled Rust.

### Clean build time

| Workload | Artha (ms) | rustc (ms) | Cargo (ms) | rustc ÷ Artha | Cargo ÷ Artha | 95% interval vs rustc |
|---|---:|---:|---:|---:|---:|---:|
| B1 · N-body and primes | 78.521 | 125.099 | 151.342 | 1.593× | 1.927× | 1.38–1.74× |
| B6 · Hash table and radix sort | 104.367 | 148.036 | 184.491 | 1.418× | 1.768× | 1.21–1.58× |
| B9 · Voxel face culling | 59.506 | 111.580 | 131.779 | 1.875× | 2.215× | 1.55–2.03× |
| B2 · 11,405 lines | 551.792 | 1,174.551 | 1,241.637 | 2.129× | 2.250× | 2.01–2.20× |
| B2 · 57,005 lines | 3,345.727 | 6,087.686 | 6,575.904 | 1.820× | 1.965× | 1.75–2.14× |

### Execution time

| Workload | Artha (ms) | rustc (ms) | Cargo (ms) | Artha ÷ rustc | Artha ÷ Cargo | 95% interval vs rustc |
|---|---:|---:|---:|---:|---:|---:|
| B1 · N-body and primes | 36.593 | 37.534 | 36.666 | 0.975× | 0.998× | 0.88–1.04× |
| B6 · Hash table and radix sort | 5.545 | 5.833 | 5.936 | 0.951× | 0.934× | 0.91–1.05× |
| B9 · Voxel face culling | 3.261 | 3.439 | 3.956 | 0.948× | 0.824× | 0.89–0.97× |
| B2 · 11,405 lines | 0.479 | 0.607 | 0.623 | 0.789× | 0.769× | 0.73–0.82× |
| B2 · 57,005 lines | 0.716 | 0.864 | 0.921 | 0.829× | 0.777× | 0.77–0.94× |

The release kernels use the existing paired raw-pointer loops in both languages. No bounds or overflow checks were removed during the syntax migration. Matching stdout verifies the tested inputs only.

Execution includes process startup, output and shutdown. The generated B2 executables do little work after startup, so their ratios tell us little about sustained throughput. B1, B6 and B9 exercise computation. Intervals describe variation across these rounds on this machine. Differences of 1–2% can also reflect the LLVM version gap.

### Build resources and executable sizes

Each numeric cell lists **Artha / controlled rustc / default Cargo**. CPU time sums user and system time across threads and can exceed wall time. Peak RSS uses the median Linux `wait4` high-water mark per build. This measures the largest individual peak in the process tree. Executable sizes include each toolchain’s default linked code and symbol settings. Stripping policies differ.

| Workload | CPU (ms) | Peak RSS (MiB) | Executable (KiB) |
|---|---:|---:|---:|
| B1 · N-body and primes | 69.1 / 103.5 / 158.6 | 73.0 / 144.9 / 144.5 | 12.6 / 4,406.0 / 451.1 |
| B6 · Hash table and radix sort | 96.0 / 124.5 / 192.1 | 74.0 / 145.5 / 145.2 | 12.7 / 4,405.3 / 450.8 |
| B9 · Voxel face culling | 50.2 / 88.8 / 137.9 | 71.4 / 142.1 / 141.9 | 9.4 / 4,403.2 / 448.3 |
| B2 · 11,405 lines | 4,003.6 / 2,518.8 / 3,092.9 | 140.1 / 281.4 / 266.8 | 210.0 / 4,488.0 / 532.7 |
| B2 · 57,005 lines | 26,999.0 / 14,951.3 / 18,690.8 | 294.0 / 594.5 / 602.1 | 1,076.0 / 4,827.1 / 872.8 |

### Where Artha spends build time

The compiler’s own stage timings exclude external process startup. Each column reports the median of nine runs. The frontend column includes input, parsing, semantic checks and AIR lowering.

| Workload | Frontend (ms) | LLVM (ms) | Link (ms) | LLVM share of internal wall time |
|---|---:|---:|---:|---:|
| B1 · N-body and primes | 0.50 | 46.54 | 24.02 | 65.7% |
| B6 · Hash table and radix sort | 0.63 | 72.81 | 23.64 | 73.8% |
| B9 · Voxel face culling | 0.37 | 26.17 | 23.65 | 53.0% |
| B2 · 11,405 lines | 32.30 | 463.94 | 27.76 | 86.4% |
| B2 · 57,005 lines | 167.09 | 3,044.22 | 30.49 | 91.5% |

## Development builds

Artha `--opt=dev`, controlled `rustc -C opt-level=0` and default `cargo build` are compared separately. The compiler executable itself was built in release mode throughout. On the largest project, the development build took 1.25 seconds in Artha and 5.33 seconds in controlled Rust. The resulting Artha executable took 20.2% longer to run (1.53 vs 1.28 ms).

### Clean build time

| Workload | Artha (ms) | rustc (ms) | Cargo (ms) | rustc ÷ Artha | Cargo ÷ Artha |
|---|---:|---:|---:|---:|---:|
| B1 · N-body and primes | 50.430 | 106.488 | 161.158 | 2.112× | 3.196× |
| B6 · Hash table and radix sort | Failed validation | — | — | — | — |
| B9 · Voxel face culling | 45.589 | 102.383 | 148.082 | 2.246× | 3.248× |
| B2 · 11,405 lines | 279.046 | 1,070.402 | 1,607.593 | 3.836× | 5.761× |
| B2 · 57,005 lines | 1,245.005 | 5,333.544 | 7,502.894 | 4.284× | 6.026× |

### Execution time

| Workload | Artha (ms) | rustc (ms) | Cargo (ms) | Artha ÷ rustc | Artha ÷ Cargo |
|---|---:|---:|---:|---:|---:|
| B1 · N-body and primes | 144.277 | 194.878 | 224.466 | 0.740× | 0.643× |
| B6 · Hash table and radix sort | Failed validation | — | — | — | — |
| B9 · Voxel face culling | 70.848 | 95.795 | 115.971 | 0.740× | 0.611× |
| B2 · 11,405 lines | 0.760 | 0.850 | 0.882 | 0.894× | 0.862× |
| B2 · 57,005 lines | 1.532 | 1.275 | 1.632 | 1.202× | 0.939× |

**B6 · Hash table and radix sort** failed the correctness check. Artha trapped on its first development warmup (SIGILL). The second multiplication in `hash_u64(1u64)` needs 127 bits. Development mode checks overflow while the Rust reference explicitly uses wrapping multiplication. The release build wraps and matched the Rust result. The failed development row has no speed ratio.

## Measurement conditions

- Intel Core i7-10850H, 12 logical CPUs, Linux, `powersave` governor. Runs were sequential on a shared host. CPU frequency and background activity were uncontrolled.
- The working tree used compiler revision `a52c274` plus the benchmark migration. The three [kernels](../benchmarks/workloads/) and [generator](../benchmarks/gen_multimod.py) have no third-party dependencies. Workspace and dependency-inclusive times therefore coincide.
- Track B used x86-64, abort on panic, no LTO, Clang 23.1.5 and mold 3.0.0. Both compilers used one code generation unit for the kernels and requested 12 for B2. Track A used an isolated Cargo home and default Cargo settings.
- Release used `--opt=o3`, `rustc -C opt-level=3` and `cargo build --release`. Clean outputs and fresh processes were used with warm OS caches. The runner removed the entire temporary Cargo target before each build. Artha timings include `--timings-json`.
- Each successful track had one build warmup and nine measured builds, then two process warmups and 15 measured executions. The starting track rotated each round. Each execution was checked against the same stdout bytes and a zero exit status.
- Release ratio intervals use 2,000 bootstrap resamples of paired rounds with replacement, Python `Random(42).choices`, recalculating the ratio of medians for each resample and taking sorted indices 50 and 1,950. An interval spanning 1.00 leaves the winner uncertain.

See the [reproduction commands](BENCHMARKS.md#running-the-five-inputs) and the [harness](../benchmarks/run.py) for exact flags. The local JSONL files contain raw wall and CPU times, peak RSS, binary sizes, output hashes, compiler stage timings and summary statistics. They are ignored by Git.
