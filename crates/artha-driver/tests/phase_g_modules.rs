//! Phase G regression tests: module namespaces, private symbol isolation,
//! selective imports, aliases, ambiguity rejection (E0659), and already-visited modules.

use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("artha_pg_{}_{}", std::process::id(), name));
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
    Ok(Command::new(out_bin).output().unwrap())
}

#[test]
fn independent_modules_share_private_fn_struct_enum_and_const_names() {
    let dir = temp_dir("priv_iso");
    let a = dir.join("mod_a.artha");
    let b = dir.join("mod_b.artha");
    let m = dir.join("main.artha");
    let bin = dir.join("main.bin");

    fs::write(
        &a,
        r#"const int FACTOR = 10

struct Boxed:
    int v

fn int helper(int x):
    return x * FACTOR

pub fn int compute_a(int x):
    Boxed b = Boxed(v: helper(x))
    return b.v + 1
"#,
    )
    .unwrap();

    fs::write(
        &b,
        r#"const int FACTOR = 100

struct Boxed:
    int v

fn int helper(int x):
    return x * FACTOR

pub fn int compute_b(int x):
    Boxed b = Boxed(v: helper(x))
    return b.v + 2
"#,
    )
    .unwrap();

    fs::write(
        &m,
        r#"import mod_a
import mod_b

fn int helper(int x):
    return x + 3

fn main():
    output(compute_a(2), compute_b(2), helper(2))
"#,
    )
    .unwrap();

    let out = compile_and_run_path(&m, &bin, OptLevel::ReleaseO2)
        .expect("private name isolation failed");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "21 202 5\n");
}

#[test]
fn aliases_allow_same_pub_names_and_already_visited_imports() {
    let dir = temp_dir("alias_pub");
    let shared = dir.join("shared.artha");
    let a = dir.join("mod_a.artha");
    let b = dir.join("mod_b.artha");
    let m = dir.join("main.artha");
    let bin = dir.join("main.bin");

    fs::write(&shared, "pub fn int base():\n    return 5\n").unwrap();
    fs::write(
        &a,
        "import shared as s\npub const int VAL = 10\npub fn int run():\n    return s.base() + VAL\n",
    )
    .unwrap();
    fs::write(
        &b,
        "import shared as s\npub const int VAL = 20\npub fn int run():\n    return s.base() + VAL\n",
    )
    .unwrap();
    fs::write(
        &m,
        "import mod_a as a\nimport mod_b as b\nimport shared as sh\nfn main():\n    output(a.run(), b.run(), a.VAL, b.VAL, sh.base())\n",
    )
    .unwrap();

    let out = compile_and_run_path(&m, &bin, OptLevel::ReleaseO2)
        .expect("alias pub isolation / already-visited failed");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "15 25 10 20 5\n");
}

#[test]
fn selective_imports_and_ambiguity_rejection() {
    let dir = temp_dir("selective");
    let a = dir.join("a.artha");
    let b = dir.join("b.artha");
    let ok_m = dir.join("ok.artha");
    let ambig_m = dir.join("ambig.artha");
    let priv_m = dir.join("priv.artha");
    let bin = dir.join("out.bin");

    fs::write(
        &a,
        "pub fn int pick():\n    return 1\npub fn int both():\n    return 11\nfn int secret():\n    return 99\n",
    )
    .unwrap();
    fs::write(
        &b,
        "pub fn int both():\n    return 22\npub fn int other():\n    return 2\n",
    )
    .unwrap();

    // Selective import with alias resolves cleanly without pulling `both` from `a`.
    fs::write(
        &ok_m,
        "import a (pick, both as a_both)\nimport b (both, other)\nfn main():\n    output(pick(), a_both(), both(), other())\n",
    )
    .unwrap();
    let out = compile_and_run_path(&ok_m, &bin, OptLevel::Dev)
        .expect("selective import failed");
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1 11 22 2\n");

    // Ambiguous bare import must fail with E0659.
    fs::write(
        &ambig_m,
        "import a\nimport b\nfn main():\n    output(both())\n",
    )
    .unwrap();
    let err = compile_and_run_path(&ambig_m, &bin, OptLevel::Dev)
        .expect_err("expected E0659 ambiguity error");
    assert!(err.contains("E0659"), "expected E0659, got: {err}");

    // Selective import of private item must fail with E0603.
    fs::write(
        &priv_m,
        "import a (secret)\nfn main():\n    output(secret())\n",
    )
    .unwrap();
    let err_p = compile_and_run_path(&priv_m, &bin, OptLevel::Dev)
        .expect_err("expected E0603 private selective import error");
    let _ = fs::remove_dir_all(&dir);
    assert!(err_p.contains("E0603"), "expected E0603, got: {err_p}");
}
