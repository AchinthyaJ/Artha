# Artha vs Rust runtime · December 23, 2026

**Artha took 8.1% less time than controlled Rust on the extended hash table and radix sort test.** The 95% interval estimates a saving of 2.5% to 14.9%. The extended N-body and voxel tests showed no clear winner against controlled Rust.

All six medians met the [runtime target](BENCHMARKS.md) of taking at most 1% longer than controlled Rust. The intervals for both N-body inputs and the longer voxel test still allow slowdowns above 1%. These measurements cover three workloads on one machine.

## Median execution time

Lower times are better. The last two columns compare Artha to controlled `rustc`. A negative change means Artha used less time. Cargo shows the runtime of the executable built with default release settings. All times exclude compilation and include process startup, output and shutdown.

| Workload | Input | Artha (ms) | rustc (ms) | Cargo (ms) | Change vs rustc | 95% interval |
|---|---|---:|---:|---:|---:|---:|
| B1 · N-body and primes | Extended | 480.940 | 486.998 | 487.015 | −1.24% | −8.50% to +7.01% |
| B6 · Hash table and radix sort | Extended | 374.265 | 407.168 | 403.299 | −8.08% | −14.89% to −2.49% |
| B9 · Voxel face culling | Extended | 293.260 | 292.991 | 357.706 | +0.09% | −2.70% to +4.98% |
| B1 · N-body and primes | Standard | 124.786 | 133.571 | 120.535 | −6.58% | −12.51% to +3.34% |
| B6 · Hash table and radix sort | Standard | 14.838 | 16.279 | 15.826 | −8.85% | −13.00% to −3.25% |
| B9 · Voxel face culling | Standard | 9.413 | 9.912 | 11.581 | −5.03% | −5.75% to −2.06% |

The Rust build settings mattered most for voxel culling. On the longer input, Artha took 18.0% less time than the Cargo release executable and 0.09% more than controlled Rust. These runs do not isolate the effect of any single flag.

## Workloads and validation

Each extended input uses the same algorithms as its [standard pair](../benchmarks/workloads/). Longer runs reduce the share of time spent starting a process. The generated B2 projects primarily measure build scaling and are excluded from this runtime study.

| Pair | Standard input | Extended input | Stdout SHA-256 prefixes, standard / extended |
|---|---|---|---|
| B1 | Prime limit 2,000,000 and 20,000 simulation steps | Prime limit 8,000,000 and 80,000 steps | `f40752e8b87c` / `9ace2cb7a36d` |
| B6 | One hash and sort run with sizes 80,000 and 200,000 | Run both for each i from 0 through 19 with sizes 80,000 + i and 200,000 + i, printing each result pair | `32ea8adfeff2` / `26ace5b8cd36` |
| B9 | 64 sweeps of a 32³ grid | 2,048 sweeps of the same grid | `721625b91931` / `14461b13b490` |

The [harness](../benchmarks/run.py) checked for zero exit status and byte-identical stdout across all three executables for each input. All 540 measured runs and 36 warmups passed.

## Measurement conditions

- Artha 0.2.0-dev used system LLVM 23.1.5. Rust 1.98.1 used LLVM 22.1.8. Backend differences can affect the results. Artha was built from `05d558d` with local IR and code generation changes. The release compiler SHA-256 was `a5e0afebfbe26d2ceb2cd680685f59f92765f06b3f0ad47a7cfd94088ab6a385`.
- Artha used `--opt=o3`. Controlled Rust used `-C opt-level=3`, abort on panic, no LTO and Clang with mold. Both targeted x86-64 with one code generation unit. Cargo used `cargo build --release --offline` in an isolated Cargo environment.
- The harness ran sequentially on logical CPU 3 of an Intel Core i7-10850H running Linux with the powersave governor. The host was shared. Clock speed and background load varied. For example, extended Artha voxel executions ranged from 270 to 935 ms. No outliers were removed.
- Each executable ran twice to warm up and 30 times for measurement, rotating the starting executable each round. The percentage change is 100 × (median Artha time ÷ median controlled Rust time − 1). Intervals use 10,000 paired bootstrap samples of 30 rounds, Python `Random(42).choices` per input, with sorted indices 250 and 9,750. They describe variation within this run.

## Reproduction

Copy the three workload directories into a fresh directory named by `$LONG`. Apply the extended inputs above to both languages in those copies. Run from the repository root with an available logical CPU. The first three JSONL records are the standard workloads and the last three are the extended copies.

```sh
cargo build --release --offline -p artha-cli
taskset -c 3 python3 benchmarks/run.py --artha-opt o3 --compile-reps 1 --run-reps 30 \
  --extra-dir "$LONG/b1_nbody_primes" \
  --extra-dir "$LONG/b6_datastructs" \
  --extra-dir "$LONG/b9_voxel_bench"
```

The local run directory `benchmarks/results/runtime_L4MoIrcl/` contains `samples.jsonl`, the input generator `prepare.py` and the interval calculation `summary.py`. Git ignores these artifacts.
