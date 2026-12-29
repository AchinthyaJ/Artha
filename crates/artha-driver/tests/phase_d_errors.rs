//! Phase D regression tests: prefix `try expr` propagation (Result & Option,
//! including Drop payloads and negative diagnostics) and pure-Artha checked parsing.

use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("artha_pd_{}_{}", std::process::id(), name));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn compile_and_run(name: &str, src: &str, opt: OptLevel) -> Result<std::process::Output, String> {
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
fn try_propagates_result_option_and_drops_locals() {
    let src = r#"import artha.core.option

struct Guard:
    int id

impl Guard:
    fn drop(inout self):
        output("drop", self.id)

enum MyErr:
    Bad(int)

fn Result[int, MyErr] parse_pos(int x):
    if(x < 0):
        return Result::[int, MyErr].Err(MyErr.Bad(x))
    return Result::[int, MyErr].Ok(x * 2)

fn Result[int, MyErr] sum_pair(int a, int b):
    Guard g = Guard(id: 1)
    int x = try parse_pos(a)
    Guard g2 = Guard(id: 2)
    int y = try parse_pos(b)
    return Result::[int, MyErr].Ok(x + y)

fn Option[int] opt_step(int x):
    if(x == 0):
        return Option::[int].None
    return Option::[int].Some(x + 10)

fn Option[int] opt_chain(int a, int b):
    int x = try opt_step(a)
    int y = try opt_step(b)
    return Option::[int].Some(x + y)

fn main():
    match(sum_pair(3, 4)):
        case Result.Ok(v):
            output("ok1", v)
        case Result.Err(err):
            match(err):
                case MyErr.Bad(e):
                    output("err1", e)
    match(sum_pair(3, -5)):
        case Result.Ok(v):
            output("ok2", v)
        case Result.Err(err):
            match(err):
                case MyErr.Bad(e):
                    output("err2", e)
    match(opt_chain(1, 2)):
        case Option.Some(v):
            output("opt1", v)
        case Option.None:
            output("opt1_none")
    match(opt_chain(1, 0)):
        case Option.Some(v):
            output("opt2", v)
        case Option.None:
            output("opt2_none")
"#;
    let out = compile_and_run("try_ok", src, OptLevel::ReleaseO2).expect("try compile failed");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let expected = "\
drop 2
drop 1
ok1 14
drop 2
drop 1
err2 -5
opt1 23
opt2_none
";
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn try_negative_diagnostics() {
    let base = "import artha.core.option\n";
    let e1 = compile_and_run(
        "try_in_int_fn",
        &format!("{base}fn int bad():\n    Option[int] o = Option::[int].None\n    int x = try o\n    return x\nfn main():\n    output(1)\n"),
        OptLevel::Dev,
    )
    .expect_err("expected E0308 for try inside non-Option fn");
    assert!(e1.contains("E0308"), "got: {e1}");

    let e2 = compile_and_run(
        "try_on_int",
        &format!("{base}fn Option[int] bad():\n    int x = try 42\n    return Option::[int].Some(x)\nfn main():\n    output(1)\n"),
        OptLevel::Dev,
    )
    .expect_err("expected E0308 for try on plain int");
    assert!(e2.contains("E0308"), "got: {e2}");

    let e3 = compile_and_run(
        "try_err_mismatch",
        &format!("{base}fn Result[int, i64] bad():\n    Result[int, i32] r = Result::[int, i32].Ok(1)\n    int x = try r\n    return Result::[int, i64].Ok(x)\nfn main():\n    output(1)\n"),
        OptLevel::Dev,
    )
    .expect_err("expected E0308 for mismatched Result error type");
    assert!(e3.contains("E0308"), "got: {e3}");
}

#[test]
fn checked_parsing_never_aborts_on_untrusted_input() {
    let src = r#"import artha.parse
import artha.core.option

fn main():
    int ok_i = 0
    match(parse_i64("9223372036854775807")):
        case Result.Ok(v):
            output("i64_max", v)
        case Result.Err(e):
            output("fail", parse_error_message(e))
    match(parse_i64("-9223372036854775808")):
        case Result.Ok(v):
            output("i64_min", v)
        case Result.Err(e):
            output("fail", parse_error_message(e))
    match(parse_i64("9223372036854775808")):
        case Result.Ok(_):
            output("bad_ovf")
        case Result.Err(e):
            output("ovf", parse_error_message(e))
    match(parse_i32("9999999999")):
        case Result.Ok(_):
            output("bad_i32")
        case Result.Err(e):
            output("i32_ovf", parse_error_message(e))
    match(parse_u64("-1")):
        case Result.Ok(_):
            output("bad_u64")
        case Result.Err(e):
            output("u64_err", parse_error_message(e))
    match(parse_f64("3.25")):
        case Result.Ok(f):
            output("f64_ok", f)
        case Result.Err(e):
            output("f64_fail", parse_error_message(e))
    match(parse_f64("nan")):
        case Result.Ok(_):
            output("bad_nan")
        case Result.Err(e):
            output("nan_err", parse_error_message(e))
    match(parse_f64("inf")):
        case Result.Ok(_):
            output("bad_inf")
        case Result.Err(e):
            output("inf_err", parse_error_message(e))
    match(parse_f64("0x1.fp3")):
        case Result.Ok(_):
            output("bad_hex")
        case Result.Err(e):
            output("hex_err", parse_error_message(e))
    match(parse_bool("true")):
        case Result.Ok(b):
            output("bool_ok", b)
        case Result.Err(_):
            output("bool_fail")
    match(parse_bool("yes")):
        case Result.Ok(_):
            output("bad_bool")
        case Result.Err(e):
            output("bool_err", parse_error_message(e))
    match(parse_i64("")):
        case Result.Ok(_):
            output("bad_empty")
        case Result.Err(e):
            output("empty_err", parse_error_message(e))
"#;
    let out = compile_and_run("parse_checked", src, OptLevel::ReleaseO2)
        .expect("parse_checked compile failed");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("i64_max 9223372036854775807\n"), "got: {s}");
    assert!(s.contains("i64_min -9223372036854775808\n"), "got: {s}");
    assert!(s.contains("ovf "), "got: {s}");
    assert!(s.contains("i32_ovf "), "got: {s}");
    assert!(s.contains("u64_err "), "got: {s}");
    assert!(s.contains("f64_ok 3.25\n"), "got: {s}");
    assert!(s.contains("nan_err "), "got: {s}");
    assert!(s.contains("inf_err "), "got: {s}");
    assert!(s.contains("hex_err "), "got: {s}");
    assert!(s.contains("bool_ok true\n"), "got: {s}");
    assert!(s.contains("bool_err "), "got: {s}");
    assert!(s.contains("empty_err "), "got: {s}");
}
