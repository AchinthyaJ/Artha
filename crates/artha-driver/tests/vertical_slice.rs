use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_path(name: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("artha_test_{}_{}", std::process::id(), name));
    p
}

fn compile_src(name: &str, src: &str, opt: OptLevel, emit_llvm: bool) -> Result<(PathBuf, Option<String>), String> {
    let src_path = temp_path(&format!("{name}.artha"));
    let bin_path = temp_path(&format!("{name}.bin"));
    fs::write(&src_path, src).unwrap();
    let opts = CompileOptions {
        input: src_path.clone(),
        output: bin_path.clone(),
        opt,
        target_cpu: "x86-64".to_owned(),
        verify_ir: true,
        emit_air: false,
        emit_llvm,
        emit_obj: false,
        timings: false,
        timings_json: false,
    };
    let mut t = Timings::start();
    let res = compile_file(&opts, &mut t);
    let _ = fs::remove_file(&src_path);
    match res {
        Ok(r) => Ok((r.binary_path, r.llvm_ir_text)),
        Err(e) => {
            let _ = fs::remove_file(&bin_path);
            Err(e)
        }
    }
}

#[test]
fn vertical_slice_runs_across_all_opt_levels() {
    let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/run/vertical_slice.artha")).unwrap();
    for (tag, opt) in [
        ("dev", OptLevel::Dev),
        ("lean", OptLevel::Lean),
        ("o2", OptLevel::ReleaseO2),
        ("o3", OptLevel::ReleaseO3),
    ] {
        let (bin, ir) = compile_src(&format!("vs_{tag}"), &src, opt, tag == "dev").expect("compile failed");
        if let Some(ir_text) = ir {
            // Correction 1: never emit `noalias` or `readonly` blindly from syntax!
            assert!(!ir_text.contains("noalias"), "unexpected unproved noalias in IR:\n{ir_text}");
            assert!(!ir_text.contains("readonly"), "unexpected unproved readonly in IR:\n{ir_text}");
            assert!(ir_text.contains("nounwind"), "expected nounwind for UnwindMode::Abort");
        }
        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "artha vertical slice ok\n");
    }
}

#[test]
fn negative_mvs_type_unsafe_and_syntax_diagnostics() {
    // extern "C" outside unsafe
    let e = compile_src(
        "neg_unsafe",
        r#"extern "C" { fn puts(s: *const u8) -> i32; } fn main() -> i32 { unsafe { } puts("x"); return 0; }"#,
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0133"), "expected E0133, got: {e}");

    // overlapping inout + let
    let e = compile_src(
        "neg_alias",
        r#"fn f(inout a: i32, b: i32) { a += b; } fn main() -> i32 { let mut x = 1; f(inout x, x); return x; }"#,
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0412"), "expected E0412, got: {e}");

    // missing inout at call site
    let e = compile_src(
        "neg_inout_mark",
        r#"fn f(inout a: i32) { a += 1; } fn main() -> i32 { let mut x = 1; f(x); return x; }"#,
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0412"), "expected E0412, got: {e}");

    // immutable assign
    let e = compile_src(
        "neg_mut",
        r#"fn main() -> i32 { let x = 1; x = 2; return x; }"#,
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0384"), "expected E0384, got: {e}");

    // i32 default literal vs i64 parameter
    let e = compile_src(
        "neg_i32_default",
        r#"fn take64(x: i64) -> i64 { return x; } fn main() -> i32 { let x = 5; let y = take64(x); return y as i32; }"#,
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0308"), "expected E0308, got: {e}");

    // legacy fn.name rejected
    let e = compile_src(
        "neg_fn_dot",
        r#"fn.main() -> i32 { return 0; }"#,
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0014"), "expected E0014, got: {e}");

    // mandatory braces enforced
    let e = compile_src(
        "neg_braces",
        r#"fn main() -> i32 { if true return 1; return 0; }"#,
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0010"), "expected E0010, got: {e}");
}

#[test]
fn two_let_params_same_var_succeeds_and_div_by_zero_traps() {
    let (bin, _) = compile_src(
        "ok_alias_let",
        r#"fn add(a: i32, b: i32) -> i32 { return a + b; } fn main() -> i32 { let x = 21; return add(x, x) - 42; }"#,
        OptLevel::ReleaseO2,
        false,
    )
    .unwrap();
    let st = Command::new(&bin).status().unwrap();
    let _ = fs::remove_file(&bin);
    assert!(st.success());

    let (tbin, _) = compile_src(
        "trap_div0",
        r#"fn div(a: i32, b: i32) -> i32 { return a / b; } fn main() -> i32 { return div(10, 0); }"#,
        OptLevel::ReleaseO2,
        false,
    )
    .unwrap();
    let tst = Command::new(&tbin).status().unwrap();
    let _ = fs::remove_file(&tbin);
    assert!(!tst.success(), "expected runtime trap on divide by zero");
}

#[test]
fn differential_vs_rustc() {
    let artha_src = r#"
extern "C" { fn printf(fmt: *const u8, v: i64) -> i32; }
fn collatz(n0: i64) -> i64 {
    let mut n = n0;
    let mut steps: i64 = 0;
    while n != 1 {
        if n % 2 == 0 {
            n = n / 2;
        } else {
            n = n * 3 + 1;
        }
        steps += 1;
    }
    return steps;
}
fn main() -> i32 {
    let mut total: i64 = 0;
    for i in 1..=200 {
        total += collatz(i as i64);
    }
    unsafe { printf("%lld\n", total); }
    return 0;
}
"#;
    let rs_src = r#"
fn collatz(mut n: i64) -> i64 {
    let mut steps: i64 = 0;
    while n != 1 {
        if n % 2 == 0 { n /= 2; } else { n = n * 3 + 1; }
        steps += 1;
    }
    steps
}
fn main() {
    let mut total: i64 = 0;
    for i in 1..=200 { total += collatz(i as i64); }
    println!("{total}");
}
"#;
    let (abin, _) = compile_src("diff_collatz", artha_src, OptLevel::ReleaseO3, false).unwrap();
    let rs_path = temp_path("diff_collatz.rs");
    let rs_bin = temp_path("diff_collatz_rs.bin");
    fs::write(&rs_path, rs_src).unwrap();
    let rsc = Command::new("rustc")
        .args(["-C", "opt-level=3", "-o"])
        .arg(&rs_bin)
        .arg(&rs_path)
        .output()
        .unwrap();
    assert!(rsc.status.success(), "rustc failed: {}", String::from_utf8_lossy(&rsc.stderr));

    let aout = Command::new(&abin).output().unwrap();
    let rout = Command::new(&rs_bin).output().unwrap();
    let _ = fs::remove_file(&abin);
    let _ = fs::remove_file(&rs_path);
    let _ = fs::remove_file(&rs_bin);

    assert_eq!(aout.status.code(), rout.status.code());
    assert_eq!(aout.stdout, rout.stdout, "stdout mismatch vs rustc");
}
