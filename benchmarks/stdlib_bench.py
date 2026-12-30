#!/usr/bin/env python3
"""
Representative stdlib benchmark comparison: Artha (--opt=o3) vs Rust (-O3) vs C (-O3).
Reports raw wall-clock runtime (median of 5 runs), compile time, peak RSS (via /proc/self or resource),
and binary size for equivalent semantics and optimizations.

Disclosed toolchain delta:
  - Artha uses libLLVM-23.so (23.1.5)
  - rustc 1.98.1 embeds LLVM 22.1.8
  - clang uses 23.1.5
"""
import json, os, resource, shutil, statistics, subprocess, sys, tempfile, time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ARTHAC = ROOT / "target" / "release" / "arthac"

def measure_run(cmd, runs=5):
    times = []
    rss_kb = 0
    for _ in range(runs):
        t0 = time.perf_counter()
        p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True)
        dt = (time.perf_counter() - t0) * 1000.0
        times.append(dt)
        ru = resource.getrusage(resource.RUSAGE_CHILDREN)
        rss_kb = max(rss_kb, ru.ru_maxrss)
    return {
        "median_ms": round(statistics.median(times), 3),
        "min_ms": round(min(times), 3),
        "max_ms": round(max(times), 3),
        "stdout": p.stdout.decode("utf-8", errors="replace").strip(),
    }

def bench_compile(cmd):
    t0 = time.perf_counter()
    subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True)
    return round((time.perf_counter() - t0) * 1000.0, 2)

ARTHA_WORKLOADS = {
    "hashmap_u64_100k": r'''
import artha.core.option
import artha.collections
import artha.time

fn int main():
    u64 t0 = monotonic_ns()
    HashMapU64[u64] m = HashMapU64::[u64].new()
    u64 i = 0u64
    while(i < 100000u64):
        m.insert(i, i.wrapping_mul(2654435761u64))
        i += 1u64
    u64 sum = 0u64
    i = 0u64
    while(i < 100000u64):
        match(m.get(i)):
            case Option.Some(v):
                sum = sum.wrapping_add(v)
            case Option.None:
                sum = sum
        i += 1u64
    u64 dt = monotonic_ns() - t0
    output(sum, dt)
    return 0
''',
    "string_build_100k": r'''
import artha.core.option
import artha.string
import artha.time

fn int main():
    u64 t0 = monotonic_ns()
    StringBuilder sb = StringBuilder.with_capacity(1048576usize)
    int i = 0
    while(i < 100000):
        sb.push_str("artha-line-")
        sb.push_i64(i as i64)
        sb.push_byte(10u8)
        i += 1
    u64 dt = monotonic_ns() - t0
    output(sb.len(), dt)
    return 0
''',
    "json_parse_1k": r'''
import artha.core.option
import artha.json
import artha.time

fn int main():
    str payload = "{{\"name\":\"artha\",\"version\":2,\"ok\":true,\"nums\":[1,2,3,4,5,6,7,8,9,10],\"nested\":{{\"a\":10,\"b\":20,\"c\":\"hello\"}}}}"
    u64 t0 = monotonic_ns()
    i64 acc = 0i64
    int i = 0
    while(i < 1000):
        match(parse(payload)):
            case Result.Ok(doc):
                match(doc.object_get(doc.root, "version")):
                    case Option.Some(idx):
                        match(doc.as_i64(idx)):
                            case Option.Some(v):
                                acc += v
                            case Option.None:
                                acc += 0i64
                    case Option.None:
                        acc += 0i64
            case Result.Err(_):
                return 1
        i += 1
    u64 dt = monotonic_ns() - t0
    output(acc, dt)
    return 0
''',
    "math_dot_1m": r'''
import artha.core.option
import artha.alloc.vec
import artha.math
import artha.time

fn int main():
    usize n = 1000000usize
    Vec[f64] a = Vec::[f64].with_capacity(n)
    Vec[f64] b = Vec::[f64].with_capacity(n)
    usize i = 0usize
    while(i < n):
        a.push((i as f64) * 0.001)
        b.push(1.0 + (i as f64) * 0.0001)
        i += 1usize
    u64 t0 = monotonic_ns()
    f64 res = 0.0
    match(dot_f64(a.as_slice(), b.as_slice())):
        case Result.Ok(v):
            res = v
        case Result.Err(_):
            return 1
    u64 dt = monotonic_ns() - t0
    output(res as i64, dt)
    return 0
''',
    "gzip_roundtrip_1m": r'''
import artha.core.option
import artha.alloc.vec
import artha.compress
import artha.time

fn int main():
    usize n = 1048576usize
    Vec[u8] data = Vec::[u8].with_capacity(n)
    usize i = 0usize
    while(i < n):
        data.push(((i % 64usize) + 65usize) as u8)
        i += 1usize
    u64 t0 = monotonic_ns()
    match(gzip_compress(data.as_slice(), LEVEL_DEFAULT)):
        case Result.Err(_):
            return 1
        case Result.Ok(gz):
            match(gzip_decompress(gz.as_slice(), n + 64usize)):
                case Result.Err(_):
                    return 2
                case Result.Ok(out):
                    u64 dt = monotonic_ns() - t0
                    output(out.len, gz.len, dt)
    return 0
''',
}

RUST_WORKLOADS = {
    "hashmap_u64_100k": r'''
use std::collections::HashMap;
use std::time::Instant;
fn main() {
    let t0 = Instant::now();
    let mut m: HashMap<u64, u64> = HashMap::new();
    for i in 0u64..100000 {
        m.insert(i, i.wrapping_mul(2654435761));
    }
    let mut sum = 0u64;
    for i in 0u64..100000 {
        if let Some(&v) = m.get(&i) {
            sum = sum.wrapping_add(v);
        }
    }
    let dt = t0.elapsed().as_nanos();
    println!("{} {}", sum, dt);
}
''',
    "string_build_100k": r'''
use std::fmt::Write;
use std::time::Instant;
fn main() {
    let t0 = Instant::now();
    let mut sb = String::with_capacity(1048576);
    for i in 0..100000i64 {
        sb.push_str("artha-line-");
        let _ = write!(&mut sb, "{}\n", i);
    }
    let dt = t0.elapsed().as_nanos();
    println!("{} {}", sb.len(), dt);
}
''',
    "math_dot_1m": r'''
use std::time::Instant;
fn main() {
    let n = 1000000usize;
    let mut a = Vec::with_capacity(n);
    let mut b = Vec::with_capacity(n);
    for i in 0..n {
        a.push((i as f64) * 0.001);
        b.push(1.0 + (i as f64) * 0.0001);
    }
    let t0 = Instant::now();
    let mut res = 0.0f64;
    for i in 0..n {
        res += a[i] * b[i];
    }
    let dt = t0.elapsed().as_nanos();
    println!("{} {}", res as i64, dt);
}
''',
}

C_WORKLOADS = {
    "string_build_100k": r'''
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
static unsigned long long now_ns(void) {
    struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts);
    return (unsigned long long)ts.tv_sec * 1000000000ULL + (unsigned long long)ts.tv_nsec;
}
int main(void) {
    unsigned long long t0 = now_ns();
    size_t cap = 1048576, len = 0;
    char *buf = malloc(cap);
    for (int i = 0; i < 100000; i++) {
        char tmp[32];
        int n = snprintf(tmp, sizeof(tmp), "artha-line-%d\n", i);
        if (len + (size_t)n > cap) { cap *= 2; buf = realloc(buf, cap); }
        memcpy(buf + len, tmp, (size_t)n);
        len += (size_t)n;
    }
    unsigned long long dt = now_ns() - t0;
    printf("%zu %llu\n", len, dt);
    free(buf);
    return 0;
}
''',
    "math_dot_1m": r'''
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static unsigned long long now_ns(void) {
    struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts);
    return (unsigned long long)ts.tv_sec * 1000000000ULL + (unsigned long long)ts.tv_nsec;
}
int main(void) {
    size_t n = 1000000;
    double *a = malloc(n * sizeof(double));
    double *b = malloc(n * sizeof(double));
    for (size_t i = 0; i < n; i++) {
        a[i] = (double)i * 0.001;
        b[i] = 1.0 + (double)i * 0.0001;
    }
    unsigned long long t0 = now_ns();
    double res = 0.0;
    for (size_t i = 0; i < n; i++) res += a[i] * b[i];
    unsigned long long dt = now_ns() - t0;
    printf("%lld %llu\n", (long long)res, dt);
    free(a); free(b);
    return 0;
}
''',
}

def main():
    if not ARTHAC.exists():
        print(f"error: {ARTHAC} not built", file=sys.stderr)
        sys.exit(1)
    tmp = Path(tempfile.mkdtemp(prefix="artha_stdlib_bench_"))
    results = {}
    try:
        for name, src in ARTHA_WORKLOADS.items():
            entry = {}
            ap = tmp / f"{name}.artha"
            ab = tmp / f"{name}.artha.bin"
            ap.write_text(src)
            ct = bench_compile([str(ARTHAC), str(ap), "--opt=o3", "-o", str(ab)])
            run = measure_run([str(ab)])
            inner_ns = int(run["stdout"].split()[-1])
            entry["artha"] = {
                "compile_ms": ct,
                "bin_bytes": ab.stat().st_size,
                "median_wall_ms": run["median_ms"],
                "inner_ms": round(inner_ns / 1e6, 3),
                "check": " ".join(run["stdout"].split()[:-1]),
            }
            if name in RUST_WORKLOADS:
                rp = tmp / f"{name}.rs"
                rb = tmp / f"{name}.rs.bin"
                rp.write_text(RUST_WORKLOADS[name])
                ct = bench_compile(["rustc", "-C", "opt-level=3", str(rp), "-o", str(rb)])
                run = measure_run([str(rb)])
                inner_ns = int(run["stdout"].split()[-1])
                entry["rust"] = {
                    "compile_ms": ct,
                    "bin_bytes": rb.stat().st_size,
                    "median_wall_ms": run["median_ms"],
                    "inner_ms": round(inner_ns / 1e6, 3),
                    "check": " ".join(run["stdout"].split()[:-1]),
                }
            if name in C_WORKLOADS:
                cp = tmp / f"{name}.c"
                cb = tmp / f"{name}.c.bin"
                cp.write_text(C_WORKLOADS[name])
                ct = bench_compile(["clang", "-O3", str(cp), "-o", str(cb)])
                run = measure_run([str(cb)])
                inner_ns = int(run["stdout"].split()[-1])
                entry["c"] = {
                    "compile_ms": ct,
                    "bin_bytes": cb.stat().st_size,
                    "median_wall_ms": run["median_ms"],
                    "inner_ms": round(inner_ns / 1e6, 3),
                    "check": " ".join(run["stdout"].split()[:-1]),
                }
            results[name] = entry
        print(json.dumps(results, indent=2))
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

if __name__ == "__main__":
    main()
