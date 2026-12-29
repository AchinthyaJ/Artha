use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("artha_m6a_{}_{}", std::process::id(), name))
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
fn raw_pointers_unsafe_gating_and_pointer_arithmetic() {
    let src = r#"fn int main():
    x = 10
    *mut i32 p = addr_of_mut(x)
    if(p.is_null()):
        return 1
    unsafe:
        *p = 42
        *p += 8
    arr = [10, 20, 30, 40]
    *const i32 base = addr_of(arr) as *const i32
    s = 0
    unsafe:
        s = *base + *(base.add(2)) + *(base.offset(3))
    null_p = 0 as *mut i32
    addr = p as usize
    roundtrip = addr as *mut i32
    v = 0
    unsafe:
        v = *roundtrip
    output("ptr", x, s, v, null_p.is_null())
    if(x == 50 and s == 80 and v == 50 and null_p.is_null()):
        return 0
    return 1
"#;
    let out = compile_and_run("raw_ptr_ok", src, OptLevel::ReleaseO2).expect("raw ptr compile failed");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ptr 50 80 50 true\n");

    // E0133: deref outside unsafe
    let e_read = compile_and_run(
        "ptr_read_safe",
        "fn int main():\n    x = 1\n    p = addr_of(x)\n    return *p\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_read.contains("E0133"), "expected E0133, got: {e_read}");

    // E0133: write deref outside unsafe
    let e_write = compile_and_run(
        "ptr_write_safe",
        "fn int main():\n    x = 1\n    p = addr_of_mut(x)\n    *p = 2\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_write.contains("E0133"), "expected E0133, got: {e_write}");

    // E0133: pointer add outside unsafe
    let e_add = compile_and_run(
        "ptr_add_safe",
        "fn int main():\n    x = 1\n    p = addr_of(x)\n    q = p.add(1)\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_add.contains("E0133"), "expected E0133, got: {e_add}");

    // E0384: writing through *const T
    let e_const_w = compile_and_run(
        "ptr_const_write",
        "fn int main():\n    x = 1\n    p = addr_of(x)\n    unsafe:\n        *p = 2\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_const_w.contains("E0384"), "expected E0384, got: {e_const_w}");

    // E0384: addr_of_mut on const local
    let e_const_addr = compile_and_run(
        "ptr_const_addr",
        "fn int main():\n    const x = 1\n    p = addr_of_mut(x)\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_const_addr.contains("E0384"), "expected E0384, got: {e_const_addr}");
}

#[test]
fn mutual_cycle_detection_and_non_c_abi_rejection() {
    // Mutual struct <-> enum cycle must emit E0072 without stack overflow.
    let mut_cyc = r#"struct Wrap:
    Node inner

enum Node:
    Empty
    Next(Wrap)

fn int main():
    return 0
"#;
    let err = compile_and_run("mutual_cycle", mut_cyc, OptLevel::Dev).unwrap_err();
    assert!(err.contains("E0072"), "expected E0072, got: {err}");

    // Cycle through fixed array [T; N] must emit E0072.
    let arr_cyc = r#"struct Loop:
    Loop[2] kids

fn int main():
    return 0
"#;
    let err2 = compile_and_run("array_cycle", arr_cyc, OptLevel::Dev).unwrap_err();
    assert!(err2.contains("E0072"), "expected E0072, got: {err2}");

    // Self-recursive enum via raw pointer MUST be allowed!
    let ptr_ok = r#"enum List:
    Nil
    Cons(i32, *const List)

fn int main():
    a = List.Cons(7, 0 as *const List)
    match(a):
        case List.Nil:
            return 1
        case List.Cons(v, _):
            return v - 7
    return 1
"#;
    let out = compile_and_run("enum_ptr_ok", ptr_ok, OptLevel::ReleaseO2).expect("ptr enum failed");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));

    // Exporting payload enum over extern "C" rejected with E0099.
    let c_enum = r#"enum Bad:
    A
    B(i32)

extern "C":
    fn take(Bad b)

fn int main():
    return 0
"#;
    let err3 = compile_and_run("extern_c_enum", c_enum, OptLevel::Dev).unwrap_err();
    assert!(err3.contains("E0099"), "expected E0099, got: {err3}");
}

#[test]
fn saturating_float_to_int_min_literals_and_struct_array_store() {
    let src = r#"struct Grid:
    int[4] cells

fn int main():
    int a = -2147483648
    int b:i64 = -9223372036854775808i64
    nan = 0.0 / 0.0
    inf = 1.0 / 0.0
    ninf = -1.0 / 0.0
    sn = nan as i32
    si = inf as i32
    sni = ninf as i32
    un = nan as u32
    ui = inf as u32
    uni = ninf as u32
    g = Grid(cells: [1, 2, 3, 4])
    g.cells[2] = 99
    output("sat", a, b, sn, si, sni, un, ui, uni, g.cells[2])
    if(a == -2147483648 and b == -9223372036854775808i64 and sn == 0 and si == 2147483647 and sni == -2147483648 and un == 0u32 and ui == 4294967295u32 and uni == 0u32 and g.cells[2] == 99):
        return 0
    return 1
"#;
    let out = compile_and_run("sat_min_grid", src, OptLevel::ReleaseO2).expect("sat/min/grid failed");
    assert!(
        out.status.success(),
        "status={} stdout={:?} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "sat -2147483648 -9223372036854775808 0 2147483647 -2147483648 0 4294967295 0 99\n"
    );
}
