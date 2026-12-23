#!/usr/bin/env python3
"""Reproducible dual-track benchmark harness for Artha vs Rust (ADR-015).

Tracks:
  - Track A: Standard Cargo release defaults (`cargo build --release`).
  - Track B: Controlled `rustc` parity (`-C opt-level=3 -C panic=abort
             -C linker=clang -C link-arg=-fuse-ld=mold -C codegen-units=1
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
import resource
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
    return {
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "git_sha": cmd_out(["git", "-C", str(ROOT), "rev-parse", "--short", "HEAD"]),
        "rustc_vv": cmd_out(["rustc", "-vV"]),
        "cargo_v": cmd_out(["cargo", "--version"]),
        "llvm_config_v": cmd_out(["llvm-config", "--version"]),
        "clang_v": cmd_out(["clang", "--version"]).splitlines()[0],
        "mold_v": cmd_out(["mold", "--version"]),
        "cpu_model": cpu_model,
        "governor": governor,
        "artha_llvm_delta_note": "Artha links system libLLVM-23.so (23.1.5); rustc 1.98.1 embeds LLVM 22.1.8",
    }


def measure_cmd(cmd, cwd=None, env=None):
    ru0 = resource.getrusage(resource.RUSAGE_CHILDREN)
    t0 = time.perf_counter()
    r = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True)
    wall_ms = (time.perf_counter() - t0) * 1000.0
    ru1 = resource.getrusage(resource.RUSAGE_CHILDREN)
    user_ms = (ru1.ru_utime - ru0.ru_utime) * 1000.0
    sys_ms = (ru1.ru_stime - ru0.ru_stime) * 1000.0
    return r, {
        "wall_ms": round(wall_ms, 3),
        "user_ms": round(max(0.0, user_ms), 3),
        "sys_ms": round(max(0.0, sys_ms), 3),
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
    }


def sha256_text(s):
    return hashlib.sha256(s.encode("utf-8")).hexdigest()


def run_workload(name, wdir, compile_reps, run_reps_override, artha_opt, target_cpu):
    artha_src = wdir / "main.artha"
    rs_src = (wdir / "src" / "main.rs") if (wdir / "src" / "main.rs").exists() else (wdir / "main.rs")
    cargo_toml = wdir / "Cargo.toml"

    print(f"\n=== Workload: {name} (artha={artha_opt}, cpu={target_cpu}) ===")
    bin_dir = Path(tempfile.mkdtemp(prefix=f"artha_bench_{name}_"))
    artha_bin = bin_dir / f"{name}_artha"
    rustc_bin = bin_dir / f"{name}_rustc"
    cargo_target = bin_dir / "cargo_target"

    record = {
        "workload": name,
        "artha_opt": artha_opt,
        "target_cpu": target_cpu,
        "compile": {},
        "runtime": {},
        "binary_bytes": {},
        "checksum": {},
        "status": "OK",
    }

    env = os.environ.copy()
    env["ARTHA_STDLIB"] = str(ROOT / "stdlib")

    # 1. Compile Artha (1 warmup + N measured)
    artha_cmd = [
        str(ARTHAC),
        str(artha_src),
        "-o",
        str(artha_bin),
        f"--opt={artha_opt}",
        f"--target-cpu={target_cpu}",
        "--timings-json",
    ]
    r_w, _ = measure_cmd(artha_cmd, env=env)
    if r_w.returncode != 0:
        print(f"  [FAIL] artha compile failed:\n{r_w.stderr}")
        record["status"] = "ARTHA_COMPILE_FAIL"
        shutil.rmtree(bin_dir, ignore_errors=True)
        return record
    artha_timings_sample = None
    artha_c = []
    for _ in range(compile_reps):
        if artha_bin.exists():
            artha_bin.unlink()
        r, m = measure_cmd(artha_cmd, env=env)
        if r.returncode != 0:
            raise RuntimeError(f"artha compile failed: {r.stderr}")
        artha_c.append(m)
        if artha_timings_sample is None and r.stderr.strip().startswith("{"):
            try:
                artha_timings_sample = json.loads(r.stderr.strip().splitlines()[-1])
            except Exception:
                pass
    record["compile"]["artha"] = summarize(artha_c)
    record["compile"]["artha_timings_sample"] = artha_timings_sample
    record["binary_bytes"]["artha"] = artha_bin.stat().st_size

    # 2. Compile Track B: Controlled rustc
    rustc_cmd = [
        "rustc",
        "--edition=2021",
        str(rs_src),
        "-o",
        str(rustc_bin),
        "-C", "opt-level=3",
        "-C", "panic=abort",
        "-C", "linker=clang",
        "-C", "link-arg=-fuse-ld=mold",
        "-C", "codegen-units=1",
        "-C", f"target-cpu={target_cpu}",
    ]
    r_rw, _ = measure_cmd(rustc_cmd)
    if r_rw.returncode != 0:
        print(f"  [FAIL] rustc compile failed:\n{r_rw.stderr}")
        record["status"] = "RUSTC_COMPILE_FAIL"
        shutil.rmtree(bin_dir, ignore_errors=True)
        return record
    rustc_c = []
    for _ in range(compile_reps):
        if rustc_bin.exists():
            rustc_bin.unlink()
        r, m = measure_cmd(rustc_cmd)
        if r.returncode != 0:
            raise RuntimeError(f"rustc compile failed: {r.stderr}")
        rustc_c.append(m)
    record["compile"]["track_b_rustc"] = summarize(rustc_c)
    record["binary_bytes"]["track_b_rustc"] = rustc_bin.stat().st_size

    # 3. Compile Track A: Unmodified Cargo release defaults (if Cargo.toml exists)
    cargo_bin = None
    if cargo_toml.exists():
        cargo_cmd = [
            "cargo", "build", "--release", "--offline",
            "--manifest-path", str(cargo_toml),
            "--target-dir", str(cargo_target),
        ]
        if cargo_target.exists():
            shutil.rmtree(cargo_target)
        r_cw, _ = measure_cmd(cargo_cmd)
        if r_cw.returncode != 0:
            print(f"  [WARN] cargo compile failed:\n{r_cw.stderr}")
        else:
            cargo_c = []
            for _ in range(compile_reps):
                shutil.rmtree(cargo_target, ignore_errors=True)
                r, m = measure_cmd(cargo_cmd)
                if r.returncode != 0:
                    raise RuntimeError(f"cargo compile failed: {r.stderr}")
                cargo_c.append(m)
            record["compile"]["track_a_cargo"] = summarize(cargo_c)
            cand = cargo_target / "release" / name
            if cand.exists():
                cargo_bin = cand
                record["binary_bytes"]["track_a_cargo"] = cand.stat().st_size

    # 4. Correctness checksum parity check
    ra = subprocess.run([str(artha_bin)], capture_output=True, text=True)
    rr = subprocess.run([str(rustc_bin)], capture_output=True, text=True)
    ha = sha256_text(ra.stdout)
    hr = sha256_text(rr.stdout)
    record["checksum"] = {
        "artha_rc": ra.returncode,
        "rustc_rc": rr.returncode,
        "artha_stdout": ra.stdout.strip(),
        "rustc_stdout": rr.stdout.strip(),
        "artha_sha256": ha,
        "rustc_sha256": hr,
        "match": (ra.returncode == rr.returncode == 0 and ha == hr),
    }
    if not record["checksum"]["match"]:
        print(f"  [FAIL] CHECKSUM MISMATCH! artha={ra.stdout!r} rustc={rr.stdout!r}")
        record["status"] = "CHECKSUM_MISMATCH"
        shutil.rmtree(bin_dir, ignore_errors=True)
        return record

    # 5. Runtime measurement (2 warmups + N reps, symmetric subprocess timing)
    _, probe = measure_cmd([str(rustc_bin)])
    run_reps = run_reps_override if run_reps_override else (7 if probe["wall_ms"] >= 1000.0 else 15)
    for _ in range(2):
        subprocess.run([str(artha_bin)], capture_output=True)
        subprocess.run([str(rustc_bin)], capture_output=True)

    artha_r = [measure_cmd([str(artha_bin)])[1] for _ in range(run_reps)]
    rustc_r = [measure_cmd([str(rustc_bin)])[1] for _ in range(run_reps)]
    record["runtime"]["artha"] = summarize(artha_r)
    record["runtime"]["track_b_rustc"] = summarize(rustc_r)

    if cargo_bin is not None:
        cargo_r = [measure_cmd([str(cargo_bin)])[1] for _ in range(run_reps)]
        record["runtime"]["track_a_cargo"] = summarize(cargo_r)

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

    shutil.rmtree(bin_dir, ignore_errors=True)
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
            if d.is_dir() and (not args.workloads or d.name in args.workloads):
                targets.append((d.name, d))
    for ed in args.extra_dir:
        p = Path(ed)
        targets.append((p.name, p))

    RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    out_path = Path(args.out) if args.out else RESULTS_DIR / f"bench_{time.strftime('%Y%m%d_%H%M%S')}.jsonl"

    records = []
    for name, wdir in targets:
        rec = run_workload(name, wdir, args.compile_reps, args.run_reps, args.artha_opt, args.target_cpu)
        rec["meta"] = meta
        records.append(rec)

    with out_path.open("w") as f:
        for rec in records:
            f.write(json.dumps(rec) + "\n")
    print(f"\nWrote raw JSONL results to {out_path}")

    if any(r["status"] != "OK" for r in records):
        sys.exit(1)


if __name__ == "__main__":
    main()
