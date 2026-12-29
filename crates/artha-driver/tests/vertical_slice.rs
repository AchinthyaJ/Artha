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
        target_triple: None,
        verify_ir: true,
        emit_air: false,
        emit_llvm,
        emit_obj: false,
        timings: false,
        timings_json: false,
        verbose_errors: true,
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
        "extern \"C\":\n    fn i32 puts(*const u8 s)\nfn int main():\n    puts(\"x\")\n    return 0\n",
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0133"), "expected E0133, got: {e}");

    // overlapping inout + let (still rejected without call-site inout keyword!)
    let e = compile_src(
        "neg_alias",
        "fn f(inout int a, int b):\n    a += b\nfn int main():\n    x = 1\n    f(x, x)\n    return x\n",
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0412"), "expected E0412, got: {e}");

    // const immutable reassignment
    let e = compile_src(
        "neg_const",
        "fn int main():\n    const x = 1\n    x = 2\n    return x\n",
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0384"), "expected E0384, got: {e}");

    // passing const to inout param
    let e = compile_src(
        "neg_const_inout",
        "fn bump(inout int a):\n    a += 1\nfn int main():\n    const x = 1\n    bump(x)\n    return x\n",
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0384"), "expected E0384, got: {e}");

    // i32 default literal vs i64 parameter
    let e = compile_src(
        "neg_i32_default",
        "fn i64 take64(i64 x):\n    return x\nfn int main():\n    x = 5\n    y = take64(x)\n    return y as i32\n",
        OptLevel::Dev,
        false,
    )
    .unwrap_err();
    assert!(e.contains("E0308"), "expected E0308, got: {e}");

    // legacy fn.name rejected
    let e = compile_src("neg_fn_dot", "fn.main() -> i32:\n    return 0\n", OptLevel::Dev, false).unwrap_err();
    assert!(e.contains("E0014"), "expected E0014, got: {e}");

    // braces rejected (no `{}` for code blocks in Artha v0.2)
    let e = compile_src("neg_braces", "fn int main() { return 0; }\n", OptLevel::Dev, false).unwrap_err();
    assert!(e.contains("E0015") || e.contains("E0010") || e.contains("E0018"), "expected a parse error, got: {e}");
}

#[test]
fn two_let_params_same_var_succeeds_and_div_by_zero_traps() {
    let (bin, _) = compile_src(
        "ok_alias_let",
        "fn int add(int a, int b):\n    return a + b\nfn int main():\n    x = 21\n    return add(x, x) - 42\n",
        OptLevel::ReleaseO2,
        false,
    )
    .unwrap();
    let st = Command::new(&bin).status().unwrap();
    let _ = fs::remove_file(&bin);
    assert!(st.success());

    let (tbin, _) = compile_src(
        "trap_div0",
        "fn int div(int a, int b):\n    return a / b\nfn int main():\n    return div(10, 0)\n",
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
    let artha_src = r#"extern "C":
    fn i32 printf(*const u8 fmt, i64 v)

fn i64 collatz(i64 n0):
    n = n0
    int steps:i64 = 0
    while(n != 1):
        if(n % 2 == 0):
            n = n / 2
        else:
            n = n * 3 + 1
        steps += 1
    return steps

fn int main():
    int total:i64 = 0
    for i in (1, 201, i++):
        total += collatz(i as i64)
    unsafe:
        printf("%lld\n", total)
    return 0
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
