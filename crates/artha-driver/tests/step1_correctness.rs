use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const ALL_OPTS: [(&str, OptLevel); 4] = [
    ("dev", OptLevel::Dev),
    ("lean", OptLevel::Lean),
    ("o2", OptLevel::ReleaseO2),
    ("o3", OptLevel::ReleaseO3),
];

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("artha_step1_{}_{}", std::process::id(), name));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn compile_and_run_src(name: &str, src: &str, opt: OptLevel) -> Result<std::process::Output, String> {
    let dir = temp_dir(name);
    let sp = dir.join("main.artha");
    let bp = dir.join("main.bin");
    fs::write(&sp, src).unwrap();
    let mut t = Timings::start();
    let res = compile_file(
        &CompileOptions {
            input: sp,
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
    if let Err(e) = res {
        let _ = fs::remove_dir_all(&dir);
        return Err(e);
    }
    let out = Command::new(&bp).output().unwrap();
    let _ = fs::remove_dir_all(&dir);
    Ok(out)
}

#[test]
fn definite_init_across_branches_and_loops() {
    // Negative: uninitialized along false branch of if without else.
    let e = compile_and_run_src(
        "definit_if_no_else",
        "fn main():\n    int n\n    if(false):\n        n = 7\n    output(n)\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e.contains("E0381"), "expected E0381, got: {e}");

    // Negative: initialized in then, not in else.
    let e = compile_and_run_src(
        "definit_if_else_partial",
        "fn main():\n    int n\n    if(true):\n        n = 7\n    else:\n        int m = 1\n    output(n)\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e.contains("E0381"), "expected E0381, got: {e}");

    // Negative: initialized only inside while loop body (0 iterations possible).
    let e = compile_and_run_src(
        "definit_while",
        "fn main():\n    int n\n    bool flag = false\n    while(flag):\n        n = 7\n    output(n)\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e.contains("E0381"), "expected E0381, got: {e}");

    // Negative: conditional break before initialization inside loop.
    let e = compile_and_run_src(
        "definit_loop_cond_break",
        "fn main():\n    int n\n    loop:\n        if(true):\n            break\n        n = 7\n    output(n)\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e.contains("E0381"), "expected E0381, got: {e}");

    // Negative: match arm fails to initialize.
    let e = compile_and_run_src(
        "definit_match_partial",
        "enum S:\n    A\n    B\nfn main():\n    int n\n    S s = S.A\n    match(s):\n        case S.A:\n            n = 1\n        case S.B:\n            int k = 2\n    output(n)\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e.contains("E0381"), "expected E0381, got: {e}");

    // Positive: both branches initialize, plus diverging then-branch + match all arms.
    let ok_src = r#"enum S:
    A
    B

fn int pick(bool c, S s):
    int a
    if(c):
        a = 10
    else:
        a = 20

    int b
    if(false):
        return 99
    else:
        b = 5

    int d
    match(s):
        case S.A:
            d = 3
        case S.B:
            d = 4
    return a + b + d

fn main():
    output(pick(true, S.A), pick(false, S.B))
"#;
    for (tag, opt) in ALL_OPTS {
        let out = compile_and_run_src(&format!("definit_ok_{tag}"), ok_src, opt).expect("definit ok failed");
        assert!(out.status.success(), "opt={tag} failed");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "18 29\n");
    }
}

#[test]
fn counted_loop_continue_advances_step() {
    let src = r#"fn main():
    for i in (4):
        if(i == 1):
            continue
        output(i)
    for j in (1, 7, j += 2):
        if(j == 3):
            continue
        output(j)
    for k in (4, 0, k--):
        if(k == 2):
            continue
        output(k)
"#;
    for (tag, opt) in ALL_OPTS {
        let out = compile_and_run_src(&format!("loop_cont_{tag}"), src, opt).expect("loop_cont failed");
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "0\n2\n3\n1\n5\n4\n3\n1\n",
            "opt={tag}"
        );
    }
}

#[test]
fn wrapping_arithmetic_and_b6_dev_mode() {
    let src = r#"fn u64 hash_u64(u64 x):
    z = (x ^ (x >> 30u64)).wrapping_mul(0xbf58476d1ce4e5b9u64)
    z = (z ^ (z >> 27u64)).wrapping_mul(0x94d049bb133111ebu64)
    return z ^ (z >> 31u64)

fn main():
    i32 max_i = 2147483647
    i32 wrapped_i = max_i.wrapping_add(1)
    u64 wrapped_u = 0u64.wrapping_sub(1u64)
    u64 shl_u = 1u64.wrapping_shl(65u32)
    i32 shr_i = (-8).wrapping_shr(1u32)
    output(wrapped_i, wrapped_u, shl_u, shr_i, hash_u64(1u64))
"#;
    let mut expected = None;
    for (tag, opt) in ALL_OPTS {
        let out = compile_and_run_src(&format!("wrap_{tag}"), src, opt).expect("wrap compile failed");
        assert!(out.status.success(), "opt={tag} trapped/failed: {:?}", out.status);
        let s = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(s.starts_with("-2147483648 18446744073709551615 2 -4 "), "opt={tag} got {s}");
        if let Some(ref exp) = expected {
            assert_eq!(&s, exp, "opt={tag} mismatch");
        } else {
            expected = Some(s);
        }
    }

    // Verify B6 datastructs workload compiles and runs cleanly across dev, lean, o2, o3!
    let b6_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks/workloads/b6_datastructs/main.artha");
    let dir = temp_dir("b6_all_opts");
    let mut b6_out = None;
    for (tag, opt) in ALL_OPTS {
        let bp = dir.join(format!("b6_{tag}"));
        let mut t = Timings::start();
        compile_file(
            &CompileOptions {
                input: b6_path.clone(),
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
        )
        .unwrap_or_else(|e| panic!("b6 failed in {tag}: {e}"));
        let out = Command::new(&bp).output().unwrap();
        assert!(out.status.success(), "b6 runtime failed in {tag}: {:?}", out.status);
        let s = String::from_utf8_lossy(&out.stdout).to_string();
        if let Some(ref exp) = b6_out {
            assert_eq!(&s, exp, "b6 stdout mismatch in {tag}");
        } else {
            b6_out = Some(s);
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn module_visibility_and_interface_validation() {
    let dir = temp_dir("vis");
    let lib = dir.join("secret.artha");
    let bin = dir.join("main.bin");
    fs::write(
        &lib,
        r#"fn int hidden_fn():
    return 1

struct HiddenStruct:
    int x

pub struct OpenStruct:
    pub int open_f
    int secret_f

    fn int secret_m(self):
        return self.secret_f
"#,
    )
    .unwrap();

    for (case_name, main_src, expected_code) in [
        ("priv_fn", "import secret\nfn main():\n    output(hidden_fn())\n", "E0603"),
        ("priv_struct", "import secret\nfn main():\n    HiddenStruct h = HiddenStruct(x: 1)\n    output(h.x)\n", "E0603"),
        ("priv_field_init", "import secret\nfn main():\n    OpenStruct o = OpenStruct(open_f: 1, secret_f: 2)\n    output(o.open_f)\n", "E0451"),
        ("priv_method", "import secret\nfn int mk():\n    return 1\nfn main():\n    output(mk())\n", ""),
    ] {
        if expected_code.is_empty() {
            continue;
        }
        let mp = dir.join(format!("{case_name}.artha"));
        fs::write(&mp, main_src).unwrap();
        let mut t = Timings::start();
        let err = compile_file(
            &CompileOptions {
                input: mp,
                output: bin.clone(),
                opt: OptLevel::Dev,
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
        )
        .unwrap_err();
        assert!(err.contains(expected_code), "{case_name}: expected {expected_code}, got: {err}");
    }
    let _ = fs::remove_dir_all(&dir);

    // Interface declaration must fail loudly instead of silently compiling.
    let e = compile_and_run_src(
        "iface_unknown",
        "struct Cube implements Unknown:\n    int size\nfn main():\n    output(1)\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e.contains("E0405"), "expected E0405, got: {e}");
}

#[test]
fn loop_carried_and_conditional_move_safety() {
    // Loop-carried move of outer non-Copy struct must fail with E0401.
    let e = compile_and_run_src(
        "loop_move",
        r#"struct Res:
    int id
    fn drop(inout self):
        output(self.id)

fn consume(sink Res r):
    output(r.id)

fn main():
    r = Res(id: 1)
    i = 0
    while(i < 2):
        consume(move r)
        i++
"#,
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e.contains("E0401"), "expected E0401, got: {e}");

    // Conditional move in `if` followed by use must fail with E0401.
    let e = compile_and_run_src(
        "cond_move_use",
        r#"struct Res:
    int id
    fn drop(inout self):
        output(self.id)

fn consume(sink Res r):
    output(r.id)

fn main():
    r = Res(id: 1)
    if(true):
        consume(move r)
    output(r.id)
"#,
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e.contains("E0401"), "expected E0401, got: {e}");
}
