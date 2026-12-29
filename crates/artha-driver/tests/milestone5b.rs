use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("artha_m5b_{}_{}", std::process::id(), name))
}

fn compile_and_run(name: &str, src: &str, opt: OptLevel) -> Result<std::process::Output, String> {
    let sp = temp_path(&format!("{name}.artha"));
    let bp = temp_path(&format!("{name}.bin"));
    fs::write(&sp, src).unwrap();
    let mut t = Timings::start();
    let res = compile_file(
        &CompileOptions {
            input: sp.clone(),
            output: bp.clone(),
            opt,
            target_cpu: "x86-64".into(),
            target_triple: None,
            verify_ir: true,
            emit_air: false,
            emit_llvm: false,
            emit_obj: false,
            timings: false,
            timings_json: false,
            verbose_errors: true,
        },
        &mut t,
    );
    let _ = fs::remove_file(&sp);
    res?;
    let out = Command::new(&bp).output().unwrap();
    let _ = fs::remove_file(&bp);
    Ok(out)
}

#[test]
fn enum_payloads_and_exhaustive_match() {
    let src = r#"enum Voxel:
    Air
    Solid(u16)
    Fluid(u8, i64)

fn i64 opacity(Voxel v):
    match(v):
        case Voxel.Air:
            return 0i64
        case Voxel.Solid(id):
            return id as i64
        case Voxel.Fluid(lvl, extra):
            return (lvl as i64) + extra

fn Voxel make_fluid(u8 lvl, i64 extra):
    return Voxel.Fluid(lvl, extra)

fn int main():
    a = opacity(Voxel.Air)
    b = opacity(Voxel.Solid(255u16))
    f = make_fluid(12u8, 1000i64)
    c = opacity(f)
    output("voxel", a, b, c)
    if(a == 0i64 and b == 255i64 and c == 1012i64):
        return 0
    return 1
"#;
    let out = compile_and_run("enum_voxel", src, OptLevel::ReleaseO2).expect("enum compile failed");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "voxel 0 255 1012\n");

    // Non-exhaustive match must fail with E0510!
    let bad = r#"enum Kind:
    A
    B

fn int f(Kind k):
    match(k):
        case Kind.A:
            return 1
    return 0
"#;
    let err = compile_and_run("non_exh", bad, OptLevel::Dev).unwrap_err();
    assert!(err.contains("E0510"), "expected E0510, got: {err}");
}

#[test]
fn non_escaping_slices_and_adr006_rejections() {
    let ok = r#"fn int sum_slice(Slice[i32] xs):
    total = 0
    for i in (xs.len() as i32):
        total += xs[i]
    return total

fn double_all(MutSlice[i32] xs):
    for i in (xs.len() as i32):
        xs[i] = xs[i] * 2

fn int main():
    arr = [1, 2, 3, 4, 5]
    s = sum_slice(arr.as_slice())
    double_all(arr.as_mut_slice())
    s2 = sum_slice(arr.as_slice())
    output("slices", s, s2)
    if(s == 15 and s2 == 30):
        return 0
    return 1
"#;
    let out = compile_and_run("slices_ok", ok, OptLevel::ReleaseO2).expect("slices compile failed");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "slices 15 30\n");

    // E0410: storing non-escaping Slice in struct forbidden
    let e_struct = compile_and_run(
        "esc_struct",
        "struct Bad:\n    Slice[i32] xs\nfn int main():\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_struct.contains("E0410"), "expected E0410, got: {e_struct}");

    // E0410: storing non-escaping Slice in enum forbidden
    let e_enum = compile_and_run(
        "esc_enum",
        "enum Bad:\n    View(Slice[i32])\nfn int main():\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_enum.contains("E0410"), "expected E0410, got: {e_enum}");

    // E0411: returning Slice derived from local array forbidden
    let e_ret = compile_and_run(
        "esc_ret",
        "fn Slice[i32] dangle():\n    a = [1, 2, 3]\n    v = a.as_slice()\n    return v\nfn int main():\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_ret.contains("E0411"), "expected E0411, got: {e_ret}");

    // E0384: writing through immutable Slice forbidden
    let e_imm = compile_and_run(
        "imm_slice",
        "fn bad(Slice[i32] xs):\n    xs[0] = 5\nfn int main():\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_imm.contains("E0384"), "expected E0384, got: {e_imm}");

    // E0384: taking MutSlice of immutable const array forbidden
    let e_cmut = compile_and_run(
        "const_mut_slice",
        "fn take(MutSlice[i32] xs):\n    xs[0] = 1\nfn int main():\n    const a = [1, 2, 3]\n    take(a.as_mut_slice())\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_cmut.contains("E0384"), "expected E0384, got: {e_cmut}");

    // E0411: reassignment escape forbidden
    let e_reassign = compile_and_run(
        "esc_reassign",
        "fn Slice[i32] dangle(Slice[i32] p):\n    a = [1, 2, 3]\n    v = p\n    v = a.as_slice()\n    return v\nfn int main():\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_reassign.contains("E0411"), "expected E0411, got: {e_reassign}");

    // E0411: call-mediated escape forbidden
    let e_call = compile_and_run(
        "esc_call",
        "fn Slice[i32] id(Slice[i32] x):\n    return x\nfn Slice[i32] dangle():\n    a = [1, 2, 3]\n    return id(a.as_slice())\nfn int main():\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_call.contains("E0411"), "expected E0411, got: {e_call}");

    // E0384: rebinding a MutSlice parameter handle forbidden
    let e_rebind = compile_and_run(
        "rebind_slice",
        "fn bad(MutSlice[i32] xs, MutSlice[i32] ys):\n    xs = ys\nfn int main():\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_rebind.contains("E0384"), "expected E0384, got: {e_rebind}");

    // Slice bounds traps at index == len and negative index in both Dev and ReleaseO2
    let oob_hi = compile_and_run(
        "slice_oob_hi",
        "fn int get_at(Slice[i32] xs, int i):\n    return xs[i]\nfn int main():\n    a = [10, 20, 30]\n    return get_at(a.as_slice(), 3)\n",
        OptLevel::ReleaseO2,
    )
    .expect("slice oob hi compile failed");
    assert!(!oob_hi.status.success(), "expected OOB trap at index == len");

    let oob_neg = compile_and_run(
        "slice_oob_neg",
        "fn int get_at(Slice[i32] xs, int i):\n    return xs[i]\nfn int main():\n    a = [10, 20, 30]\n    return get_at(a.as_slice(), -1)\n",
        OptLevel::ReleaseO2,
    )
    .expect("slice oob neg compile failed");
    assert!(!oob_neg.status.success(), "expected OOB trap at index == -1");
}
