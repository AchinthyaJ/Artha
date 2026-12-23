#!/usr/bin/env python3
"""Reproducible dual-track benchmark harness for Artha vs Rust (ADR-015).

Tracks:
  - Track A: Standard Cargo release defaults (`cargo build --release`).
  - Track B: Controlled `rustc` parity (`-C opt-level=3 -C panic=abort
             -C linker=clang -C link-arg=-fuse-ld=mold -C codegen-units=<matched> -C lto=off
             -C target-cpu=x86-64`).

Mandatory disclosures logged to JSONL:
  - LLVM version delta (Artha libLLVM-23.so 23.1.5 vs rustc embedded 22.1.8)
  - CPU model, scaling governor, git SHA, raw samples, bootstrap 95% CIs
  - Exact stdout SHA-256 parity check before timing is accepted
"""

import argparse
import hashlib
import json
import os
import random
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ARTHAC = ROOT / "target" / "release" / "arthac"
WORKLOADS_DIR = ROOT / "benchmarks" / "workloads"
RESULTS_DIR = ROOT / "benchmarks" / "results"


def cmd_out(cmd):
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, check=True)
        return r.stdout.strip()
    except Exception as e:
        return f"error: {e}"


def env_metadata():
    cpu_model = "unknown"
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                cpu_model = line.split(":", 1)[1].strip()
                break
    except Exception:
        pass
    governor = "unknown"
    gov_p = Path("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor")
    if gov_p.exists():
        governor = gov_p.read_text().strip()
    llvm = cmd_out(["llvm-config", "--version"])
    rustc = cmd_out(["rustc", "-vV"])
    rust_llvm = next(line.split(": ", 1)[1] for line in rustc.splitlines()
                     if line.startswith("LLVM version: "))
    return {
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "git_sha": cmd_out(["git", "-C", str(ROOT), "rev-parse", "--short", "HEAD"]),
        "git_changes": cmd_out(["git", "-C", str(ROOT), "status", "--short"]),
        "arthac": cmd_out([str(ARTHAC), "--version"]),
        "rustc_vv": rustc,
        "cargo_v": cmd_out(["cargo", "--version"]),
        "llvm_config_v": llvm,
        "clang_v": cmd_out(["clang", "--version"]).splitlines()[0],
        "mold_v": cmd_out(["mold", "--version"]),
        "cpu_model": cpu_model,
        "governor": governor,
        "cpu_flags": next(line.split(":", 1)[1].strip() for line in
                          Path("/proc/cpuinfo").read_text().splitlines() if line.startswith("flags")),
        "artha_llvm_delta_note": f"Artha LLVM {llvm} vs {rustc.splitlines()[0]} LLVM {rust_llvm}",
    }


def measure_cmd(cmd, cwd=None, env=None):
    # wait4 gives this invocation's peak RSS, unlike cumulative RUSAGE_CHILDREN.
    # File-backed capture avoids pipe buffer deadlocks with large timing traces.
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        t0 = time.perf_counter()
        with subprocess.Popen(cmd, cwd=cwd, env=env, stdout=out, stderr=err) as proc:
            _, status, usage = os.wait4(proc.pid, 0)
            proc.returncode = os.waitstatus_to_exitcode(status)
            wall_ms = (time.perf_counter() - t0) * 1000.0
        out.seek(0)
        err.seek(0)
        result = subprocess.CompletedProcess(cmd, proc.returncode, out.read(), err.read())
    return result, {
        "wall_ms": round(wall_ms, 3),
        "user_ms": round(usage.ru_utime * 1000, 3),
        "sys_ms": round(usage.ru_stime * 1000, 3),
        "peak_rss_kib": usage.ru_maxrss,
    }


def bootstrap_ci(samples, seed=42, iters=2000):
    if not samples:
        return [0.0, 0.0]
    rng = random.Random(seed)
    n = len(samples)
    meds = []
    for _ in range(iters):
        boot = [samples[rng.randrange(n)] for _ in range(n)]
        meds.append(statistics.median(boot))
    meds.sort()
    return [round(meds[int(0.025 * iters)], 3), round(meds[int(0.975 * iters)], 3)]


def summarize(samples):
    walls = [s["wall_ms"] for s in samples]
    ws = sorted(walls)
    p95 = ws[min(len(ws) - 1, int(0.95 * len(ws)))]
    q1 = ws[len(ws) // 4]
    q3 = ws[(3 * len(ws)) // 4]
    return {
        "n": len(walls),
        "median_ms": round(statistics.median(walls), 3),
        "mean_ms": round(statistics.mean(walls), 3),
        "min_ms": round(ws[0], 3),
        "max_ms": round(ws[-1], 3),
        "p95_ms": round(p95, 3),
        "iqr_ms": round(q3 - q1, 3),
        "ci95_ms": bootstrap_ci(walls),
        "raw_wall_ms": walls,
        "median_cpu_ms": round(statistics.median(s["user_ms"] + s["sys_ms"] for s in samples), 3),
        "median_peak_rss_kib": statistics.median(s["peak_rss_kib"] for s in samples),
        "samples": samples,
    }


def rotated(keys, i):
    offset = i % len(keys)
    return keys[offset:] + keys[:offset]


def run_workload(name, wdir, compile_reps, run_reps_override, artha_opt, target_cpu):
    wdir = wdir.resolve()
    artha_src = wdir / "main.artha"
    rs_src = wdir / "src/main.rs" if (wdir / "src/main.rs").exists() else wdir / "main.rs"
    # The generated B2 projects have thousands of functions. Use the same
    # parallelism on both controlled compilers. Keep small kernels single-unit.
    cgu = min(12, len(os.sched_getaffinity(0))) if any(wdir.glob("mod_*.artha")) else 1
    print(f"\n=== Workload: {name} (artha={artha_opt}, cpu={target_cpu}, units={cgu}) ===")
    record = {
        "workload": name, "artha_opt": artha_opt, "target_cpu": target_cpu,
        "controlled_cgu": cgu, "compile": {}, "runtime": {}, "binary_bytes": {},
        "checksum": {}, "status": "OK",
    }
    env = os.environ.copy()
    env["ARTHA_STDLIB"] = str(ROOT / "stdlib")
    with tempfile.TemporaryDirectory(prefix=f"artha_bench_{name}_") as tmp:
        root = Path(tmp)
        cargo_target = root / "cargo_target"
        # Isolate default Cargo from the compiler workspace's linker override
        # and user configuration. The paired workloads have no dependencies.
        env["CARGO_HOME"] = str(root / "cargo_home")
        for var in list(env):
            if var.startswith(("CARGO_PROFILE_", "CARGO_TARGET_", "CARGO_BUILD_")) or var in (
                "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "CARGO_INCREMENTAL",
            ):
                del env[var]
        bins = {"artha": root / "artha", "track_b_rustc": root / "rust"}
        rust_opt = {"o3": 3, "o2": 2, "lean": 1, "dev": 0}[artha_opt]
        commands = {
            "artha": [str(ARTHAC), str(artha_src), "-o", str(bins["artha"]),
                      f"--opt={artha_opt}", f"--target-cpu={target_cpu}", f"--cgu={cgu}",
                      "--timings-json"],
            "track_b_rustc": [
                "rustc", "--edition=2021", str(rs_src), "-o", str(bins["track_b_rustc"]),
                "-C", f"opt-level={rust_opt}", "-C", "panic=abort", "-C", "linker=clang",
                "-C", "link-arg=-fuse-ld=mold", "-C", f"codegen-units={cgu}",
                "-C", "lto=off", "-C", f"target-cpu={target_cpu}",
            ],
        }
        if (wdir / "Cargo.toml").exists():
            profile = "debug" if artha_opt == "dev" else "release"
            bins["track_a_cargo"] = cargo_target / profile / name
            commands["track_a_cargo"] = [
                "cargo", "build", *([] if profile == "debug" else ["--release"]), "--offline",
                "--manifest-path", str(wdir / "Cargo.toml"), "--target-dir", str(cargo_target),
            ]
        record["commands"] = commands
        tracks = list(commands)
        builds = {track: [] for track in tracks}
        runs = {track: [] for track in tracks}
        timings = []
        for i in range(-1, compile_reps):
            for track in rotated(tracks, i):
                if track == "track_a_cargo" and cargo_target.exists():
                    shutil.rmtree(cargo_target)
                bins[track].unlink(missing_ok=True)
                result, sample = measure_cmd(commands[track], cwd=root, env=env)
                if result.returncode or not bins[track].is_file():
                    record["status"] = f"{track.upper()}_COMPILE_FAIL"
                    record["error"] = result.stderr.decode(errors="replace")
                    print(f"  [FAIL] {track}: {record['error']}")
                    return record
                if i >= 0:
                    builds[track].append(sample)
                    if track == "artha":
                        timings.append(json.loads(result.stderr.splitlines()[-1]))
            print(f"  Clean build round {i + 1}/{compile_reps}" if i >= 0 else "  Warmup built")
        for track in tracks:
            record["compile"][track] = summarize(builds[track])
            record["binary_bytes"][track] = bins[track].stat().st_size
        artha_timings_sample = timings[0]
        record["compile"]["artha_timings_sample"] = artha_timings_sample
        record["artha_timings"] = timings

        # Check exit status and byte-exact stdout on both warmups and every run.
        expected = None
        run_reps = run_reps_override or 15
        i = -2
        while i < run_reps:
            for track in rotated(tracks, i):
                result, sample = measure_cmd([str(bins[track])], cwd=root)
                if expected is None:
                    expected = result.stdout
                if i == -2:
                    record["checksum"][track] = {
                        "sha256": hashlib.sha256(result.stdout).hexdigest(),
                        "stdout": result.stdout.decode(errors="replace"), "rc": result.returncode,
                    }
                if result.returncode or result.stdout != expected:
                    record["status"] = "CHECKSUM_MISMATCH"
                    record["checksum"]["match"] = False
                    record["error"] = f"{track} round {i}: exit {result.returncode}, stdout {result.stdout!r}"
                    print(f"  [FAIL] {record['error']}")
                    return record
                if i == -2 and track == "track_b_rustc" and not run_reps_override and sample["wall_ms"] >= 1000:
                    run_reps = 7
                if i >= 0:
                    runs[track].append(sample)
            i += 1
        record["checksum"]["match"] = True
        ha = record["checksum"]["artha"]["sha256"]
        for track in tracks:
            record["runtime"][track] = summarize(runs[track])

    # Derived ratios
    c_artha = record["compile"]["artha"]["median_ms"]
    c_b = record["compile"]["track_b_rustc"]["median_ms"]
    r_artha = record["runtime"]["artha"]["median_ms"]
    r_b = record["runtime"]["track_b_rustc"]["median_ms"]
    record["ratios"] = {
        "compile_speedup_vs_track_b": round(c_b / c_artha, 3) if c_artha > 0 else 0.0,
        "runtime_ratio_vs_track_b": round(r_artha / r_b, 4) if r_b > 0 else 0.0,
    }
    if "track_a_cargo" in record["compile"]:
        c_a = record["compile"]["track_a_cargo"]["median_ms"]
        record["ratios"]["compile_speedup_vs_track_a"] = round(c_a / c_artha, 3) if c_artha > 0 else 0.0
    if "track_a_cargo" in record["runtime"]:
        r_a = record["runtime"]["track_a_cargo"]["median_ms"]
        record["ratios"]["runtime_ratio_vs_track_a"] = round(r_artha / r_a, 4) if r_a > 0 else 0.0

    print(
        f"  checksum: MATCH ({ha[:12]})"
    )
    print(
        f"  compile: artha={c_artha:.1f}ms | trackB={c_b:.1f}ms ({record['ratios']['compile_speedup_vs_track_b']:.2f}x)"
        + (f" | trackA={record['compile']['track_a_cargo']['median_ms']:.1f}ms ({record['ratios']['compile_speedup_vs_track_a']:.2f}x)" if "track_a_cargo" in record["compile"] else "")
    )
    print(
        f"  runtime: artha={r_artha:.1f}ms | trackB={r_b:.1f}ms ({record['ratios']['runtime_ratio_vs_track_b']:.3f}x)"
        + (f" | trackA={record['runtime']['track_a_cargo']['median_ms']:.1f}ms ({record['ratios']['runtime_ratio_vs_track_a']:.3f}x)" if "track_a_cargo" in record["runtime"] else "")
    )
    if artha_timings_sample:
        st = {}
        for s in artha_timings_sample.get("stages", []):
            st[s["name"]] = round(st.get(s["name"], 0.0) + s["wall_us"] / 1000.0, 2)
        print(f"  artha stages (ms): {st} rss={artha_timings_sample.get('peak_rss_kib')}KiB")

    return record


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--workloads", nargs="*", default=None)
    ap.add_argument("--extra-dir", action="append", default=[])
    ap.add_argument("--compile-reps", type=int, default=9)
    ap.add_argument("--run-reps", type=int, default=0)
    ap.add_argument("--artha-opt", default="o3", choices=["dev", "lean", "o2", "o3"])
    ap.add_argument("--target-cpu", default="x86-64")
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    if args.compile_reps < 1 or args.run_reps < 0:
        ap.error("compile repetitions must be positive and run repetitions nonnegative")
    if not ARTHAC.exists():
        print(f"missing release arthac at {ARTHAC}; run `cargo build --release --bin arthac --offline`", file=sys.stderr)
        sys.exit(1)

    meta = env_metadata()
    print("=== Artha Dual-Track Benchmark Harness (ADR-015) ===")
    print(f"CPU: {meta['cpu_model']} | gov: {meta['governor']} | git: {meta['git_sha']}")
    print(f"DISCLOSURE: {meta['artha_llvm_delta_note']}")
    print(f"mold: {meta['mold_v']} | clang: {meta['clang_v']}")

    targets = []
    if WORKLOADS_DIR.exists():
        for d in sorted(WORKLOADS_DIR.iterdir()):
            if d.is_dir() and (args.workloads is None or d.name in args.workloads):
                targets.append((d.name, d))
    for ed in args.extra_dir:
        p = Path(ed)
        targets.append((p.name, p))

    RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    out_path = Path(args.out) if args.out else RESULTS_DIR / f"bench_{time.strftime('%Y%m%d_%H%M%S')}.jsonl"

    if not targets:
        ap.error("no workloads selected")
    records = []
    with out_path.open("w") as f:
        for name, wdir in targets:
            rec = run_workload(name, wdir, args.compile_reps, args.run_reps, args.artha_opt, args.target_cpu)
            rec["meta"] = meta
            records.append(rec)
            f.write(json.dumps(rec) + "\n")
            f.flush()
    print(f"\nWrote raw JSONL results to {out_path}")

    if any(r["status"] != "OK" for r in records):
        sys.exit(1)


if __name__ == "__main__":
    main()
