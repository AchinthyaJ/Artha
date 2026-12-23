#!/usr/bin/env python3
"""Generate paired multi-module B2 workloads (Artha + Rust + Cargo.toml).

Produces N modules x M functions (~10 KLOC or 50 KLOC) with identical semantics
and exact stdout checksum parity.
"""

import argparse
from pathlib import Path


def generate(out_dir: Path, n_mods: int, fns_per_mod: int):
    out_dir.mkdir(parents=True, exist_ok=True)
    src_dir = out_dir / "src"
    src_dir.mkdir(parents=True, exist_ok=True)

    artha_imports = []
    artha_calls = []
    rs_mods = []
    rs_calls = []

    for m in range(n_mods):
        mname = f"mod_{m:02d}"
        artha_imports.append(f"import {mname}")
        rs_mods.append(f"mod {mname};")

        a_lines = [
            f"struct S{m:02d}:",
            "    a: i64",
            "    b: i64",
            "    c: i64",
            "",
        ]
        r_lines = [
            "#[derive(Copy, Clone)]",
            f"pub struct S{m:02d} {{ pub a: i64, pub b: i64, pub c: i64 }}",
            "",
        ]

        for f in range(fns_per_mod):
            k1 = (m * 31 + f * 17 + 3) % 97 + 1
            k2 = (m * 19 + f * 29 + 5) % 89 + 1
            fname = f"m{m:02d}_f{f:03d}"
            a_lines += [
                f"fn {fname}(x: i64) -> i64:",
                f"    s = S{m:02d}(a: x + {k1}i64, b: x ^ {k2}i64, c: x * 3i64 + 1i64)",
                "    t = s.a + s.b - s.c",
                "    if (t & 1i64) == 0i64:",
                "        return (t ^ (s.a << 2i64)) + 7i64",
                "    return (t + (s.b >> 1i64)) ^ 13i64",
                "",
            ]
            r_lines += [
                f"pub fn {fname}(x: i64) -> i64 {{",
                f"    let s = S{m:02d} {{ a: x.wrapping_add({k1}), b: x ^ {k2}, c: x.wrapping_mul(3).wrapping_add(1) }};",
                "    let t = s.a.wrapping_add(s.b).wrapping_sub(s.c);",
                "    if (t & 1) == 0 {",
                "        (t ^ s.a.wrapping_shl(2)).wrapping_add(7)",
                "    } else {",
                "        t.wrapping_add(s.b >> 1) ^ 13",
                "    }",
                "}",
                "",
            ]
        # Aggregate per module
        a_lines.append(f"fn m{m:02d}_sum(seed: i64) -> i64:")
        a_lines.append("    acc = seed")
        r_lines.append(f"pub fn m{m:02d}_sum(seed: i64) -> i64 {{")
        r_lines.append("    let mut acc = seed;")
        for f in range(fns_per_mod):
            a_lines.append(f"    acc = acc + m{m:02d}_f{f:03d}(acc & 0xFFFFi64)")
            r_lines.append(f"    acc = acc.wrapping_add(m{m:02d}_f{f:03d}(acc & 0xFFFF));")
        a_lines.append("    return acc")
        r_lines.append("    acc")
        r_lines.append("}")

        (out_dir / f"{mname}.artha").write_text("\n".join(a_lines) + "\n")
        (src_dir / f"{mname}.rs").write_text("\n".join(r_lines) + "\n")
        artha_calls.append(f"    acc = acc + m{m:02d}_sum(acc & 0xFFFFi64)")
        rs_calls.append(f"    acc = acc.wrapping_add({mname}::m{m:02d}_sum(acc & 0xFFFF));")

    artha_main = (
        "\n".join(artha_imports)
        + "\n\nfn main() -> i32:\n    acc = 42i64\n"
        + "\n".join(artha_calls)
        + "\n    println(acc)\n    return 0\n"
    )
    (out_dir / "main.artha").write_text(artha_main)

    rs_main = (
        "\n".join(rs_mods)
        + "\n\nfn main() {\n    let mut acc = 42i64;\n"
        + "\n".join(rs_calls)
        + '\n    println!("{}", acc);\n}\n'
    )
    (out_dir / "main.rs").write_text(rs_main)
    (src_dir / "main.rs").write_text(rs_main)

    cargo_toml = f"""[package]
name = "{out_dir.name}"
version = "0.1.0"
edition = "2021"

[workspace]
"""
    (out_dir / "Cargo.toml").write_text(cargo_toml)
    total_loc = sum(len(p.read_text().splitlines()) for p in out_dir.glob("*.artha"))
    print(f"Generated {out_dir}: {n_mods} modules x {fns_per_mod} fns (~{total_loc} Artha LOC)")


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("out_dir")
    ap.add_argument("--mods", type=int, default=20)
    ap.add_argument("--fns", type=int, default=70)
    args = ap.parse_args()
    generate(Path(args.out_dir), args.mods, args.fns)
