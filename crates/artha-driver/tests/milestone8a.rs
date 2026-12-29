use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::process::Command;

#[test]
fn multi_cgu_cross_calls_string_dedup_and_drop() {
    let dir = std::env::temp_dir().join(format!("artha_m8a_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src_p = dir.join("main.artha");
    let bin_p = dir.join("main.bin");

    let mut src = String::from(
        "struct Tag:\n    int v\nimpl Tag:\n    fn drop(inout self):\n        if(self.v == 0):\n            output(\"drop0\")\n",
    );
    // 40 functions across multiple CGUs, each emitting its own `.str.0` literal!
    for i in 0..40 {
        src.push_str(&format!(
            "fn int f_{i}(int x):\n    t = Tag(v: {i})\n    if(x == -999):\n        output(\"s{i}\")\n    return x + t.v\n"
        ));
    }
    src.push_str("fn int main():\n    acc = 0\n");
    for i in 0..40 {
        src.push_str(&format!("    acc = f_{i}(acc)\n"));
    }
    src.push_str("    output(\"sum\", acc)\n    if(acc == 780):\n        return 0\n    return 1\n");
    fs::write(&src_p, src).unwrap();

    // Force 4 CGUs so cross-CGU calls and `.str.*` internal linkage are definitely exercised.
    std::env::set_var("ARTHA_CGU", "4");
    let mut t = Timings::start();
    let res = compile_file(
        &CompileOptions {
            input: src_p,
            output: bin_p.clone(),
            opt: OptLevel::ReleaseO2,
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
    std::env::remove_var("ARTHA_CGU");
    res.expect("multi-CGU compile failed");

    let out = Command::new(&bin_p).output().unwrap();
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "drop0\nsum 780\n");
}
