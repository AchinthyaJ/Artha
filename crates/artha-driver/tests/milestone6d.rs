use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("artha_m6d_{}_{}", std::process::id(), name));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn compile_and_run_path(input: &PathBuf, out_bin: &PathBuf, opt: OptLevel) -> Result<std::process::Output, String> {
    let mut t = Timings::start();
    compile_file(
        &CompileOptions {
            input: input.clone(),
            output: out_bin.clone(),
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
    )?;
    let out = Command::new(out_bin).output().unwrap();
    Ok(out)
}

#[test]
fn multi_file_import_stdlib_and_extern_dedup() {
    let dir = temp_dir("stdlib");
    let main_p = dir.join("main.artha");
    let math_p = dir.join("math_util.artha");
    let bin_p = dir.join("main.bin");

    fs::write(&math_p, "pub fn int sq(int x):\n    return x * x\n").unwrap();
    fs::write(
        &main_p,
        r#"import math_util
import artha.core.option
import artha.alloc.box
import artha.alloc.vec
import artha.std.time

fn int main():
    t0 = monotonic_ns()
    b = Box::[i32].new(sq(5))
    Vec[i32] v = Vec::[i32].new()
    v.push(b.get())
    v.push(17)
    t1 = monotonic_ns()
    ans = 0
    match(v.get(0usize)):
        case Option.Some(val):
            ans = val
        case Option.None:
            return 1
    output("m6d", ans, v.len, t1 >= t0)
    if(ans == 25 and v.len == 2usize and t1 >= t0):
        return 0
    return 1
"#,
    )
    .unwrap();

    let out = compile_and_run_path(&main_p, &bin_p, OptLevel::ReleaseO2).expect("m6d compile failed");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "m6d 25 2 true\n");
}

#[test]
fn circular_import_dedups_and_missing_module_errors() {
    let dir = temp_dir("circ");
    let a = dir.join("a.artha");
    let b = dir.join("b.artha");
    let bin = dir.join("a.bin");
    fs::write(&a, "import b\nfn int main():\n    return from_b() - 7\n").unwrap();
    fs::write(&b, "import a\npub fn int from_b():\n    return 7\n").unwrap();
    let out = compile_and_run_path(&a, &bin, OptLevel::Dev).expect("circular import failed");
    assert!(out.status.success());

    let missing = dir.join("miss.artha");
    fs::write(&missing, "import does_not_exist\nfn int main():\n    return 0\n").unwrap();
    let err = compile_and_run_path(&missing, &bin, OptLevel::Dev).unwrap_err();
    assert!(err.contains("E0030"), "expected E0030, got: {err}");

    // Conflicting extern "C" signatures must fail with E0428.
    let c1 = dir.join("c1.artha");
    let c2 = dir.join("c2.artha");
    fs::write(&c1, "import c2\nextern \"C\":\n    fn i32 foo(i32 x)\nfn int main():\n    return 0\n").unwrap();
    fs::write(&c2, "extern \"C\":\n    fn i32 foo(i64 x)\n").unwrap();
    let err_conf = compile_and_run_path(&c1, &bin, OptLevel::Dev).unwrap_err();
    let _ = fs::remove_dir_all(&dir);
    assert!(err_conf.contains("E0428"), "expected E0428, got: {err_conf}");
}
