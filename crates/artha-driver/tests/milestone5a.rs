use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("artha_m5a_{}_{}", std::process::id(), name))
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
fn safe_println_formats_all_primitives() {
    let src = r#"fn int main():
    output("hi", -42, 1234567890123i64, 99u64, 1.5f32, 2.25, true, false)
    output("a", "b")
    return 0
"#;
    let out = compile_and_run("println", src, OptLevel::ReleaseO2).expect("compile failed");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "hi -42 1234567890123 99 1.5 2.25 true false\na b\n"
    );
}

#[test]
fn overflow_traps_in_dev_and_wraps_in_release() {
    let src = r#"fn int add(int a, int b):
    return a + b

fn int main():
    x = add(2147483647, 1)
    if(x == (-2147483647 - 1)):
        return 0
    return 1
"#;
    let dev = compile_and_run("ovf_dev", src, OptLevel::Dev).expect("dev compile failed");
    assert!(!dev.status.success(), "expected overflow trap in Dev mode");

    let rel = compile_and_run("ovf_rel", src, OptLevel::ReleaseO2).expect("rel compile failed");
    assert!(rel.status.success(), "expected two's-complement wrap in ReleaseO2");
}

#[test]
fn shift_traps_in_dev_and_masks_in_release() {
    let src = r#"fn int shl32(int a, int b):
    return a << b

fn int main():
    if(shl32(1, 32) == 1):
        return 0
    return 1
"#;
    let dev = compile_and_run("sh_dev", src, OptLevel::Dev).expect("dev compile failed");
    assert!(!dev.status.success(), "expected shift trap in Dev mode");

    let rel = compile_and_run("sh_rel", src, OptLevel::ReleaseO2).expect("rel compile failed");
    assert!(rel.status.success(), "expected masked shift in ReleaseO2");
}

#[test]
fn fixed_arrays_insertion_sort_and_bounds_traps() {
    let sort_src = r#"fn int main():
    arr = [9, 3, 7, 1, 5, 8, 2, 6, 4, 0]
    n = arr.len()
    for i in (1, n, i++):
        key = arr[i]
        j = i - 1
        while(j >= 0 and arr[j] > key):
            arr[j + 1] = arr[j]
            j -= 1
        arr[j + 1] = key

    for k in (n):
        if(arr[k] != k):
            return 1
    output("sorted", n, arr[0], arr[9])
    return 0
"#;
    let out = compile_and_run("sort", sort_src, OptLevel::ReleaseO2).expect("sort compile failed");
    assert!(out.status.success(), "sort exit={:?} stderr={}", out.status, String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "sorted 10 0 9\n");

    let repeat_src = r#"fn int main():
    int[8] a = [3; 8]
    sum = 0
    for i in (a.len()):
        sum += a[i]
    if(sum == 24):
        return 0
    return 1
"#;
    let rout = compile_and_run("repeat", repeat_src, OptLevel::Dev).expect("repeat compile failed");
    assert!(rout.status.success());

    let oob_hi = compile_and_run(
        "oob_hi",
        "fn int get(int[3] a, int i):\n    return a[i]\nfn int main():\n    a = [1, 2, 3]\n    return get(a, 3)\n",
        OptLevel::ReleaseO2,
    )
    .unwrap();
    assert!(!oob_hi.status.success(), "expected OOB trap at index 3");

    let oob_neg = compile_and_run(
        "oob_neg",
        "fn int get(int[3] a, int i):\n    return a[i]\nfn int main():\n    a = [1, 2, 3]\n    return get(a, -1)\n",
        OptLevel::ReleaseO2,
    )
    .unwrap();
    assert!(!oob_neg.status.success(), "expected OOB trap at index -1");
}
