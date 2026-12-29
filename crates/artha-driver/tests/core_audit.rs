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

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("artha_core_audit_{}_{}", std::process::id(), name))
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
fn pemdas_precedence_associativity_and_short_circuit() {
    let src = r#"fn bool side_effect(bool ret):
    output("SE")
    return ret

fn int main():
    // Arithmetic PEMDAS & left-associativity
    output(2 + 3 * 4)
    output(2 * 3 + 4)
    output((2 + 3) * 4)
    output(10 - 3 - 2)
    output(20 / 4 / 2)
    output(10 - 2 * 3 + 4 / 2)
    output(17 % 5 + 2 * 3)
    output(-3 * 4 + 2)
    output(-(3 * 4) + 2)
    output(-10 / 3)
    output(-10 % 3)
    output(10 / -3)
    output(10 % -3)
    output(2 + 3 * 4 - 10 / 2 + 7 % 3)
    // Shifts, bitwise, comparisons, logical precedence
    output(1 << 1 + 2)
    output(1 + 2 << 1)
    output(8 >> 1 + 1)
    output(1 | 2 & 0)
    output(1 ^ 3 & 1)
    output(1 & 1 == 1)
    output(true or false and false)
    output(false and false or true)
    output(not false and false)
    output(not true or true)
    output(not (1 == 2))
    output(not 0)
    output(!5)
    // Short-circuiting
    output(false and side_effect(true))
    output(true or side_effect(false))
    output(true and side_effect(true))
    output(false or side_effect(true))
    return 0
"#;
    let expected = [
        "14", "10", "20", "5", "2", "6", "8", "-10", "-10", "-3", "-1", "-3", "1", "10", "8", "6",
        "2", "1", "0", "true", "true", "true", "false", "true", "true", "-1", "-6", "false",
        "true", "SE", "true", "SE", "true",
    ]
    .join("\n")
        + "\n";
    for (tag, opt) in ALL_OPTS {
        let out = compile_and_run(&format!("pemdas_{tag}"), src, opt).expect("compile failed");
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "opt={tag}");
    }
}

#[test]
fn signed_min_div_and_rem_by_neg_one_are_sound() {
    let src_i32_div = "fn int main():\n    int a = -2147483648\n    int b = -1\n    output(a / b)\n    return 0\n";
    let src_i32_rem = "fn int main():\n    int a = -2147483648\n    int b = -1\n    output(a % b)\n    return 0\n";
    let src_i8_div = "fn int main():\n    i8 a = -128i8\n    i8 b = -1i8\n    output(a / b)\n    return 0\n";
    let src_i64_div = "fn int main():\n    i64 a = -9223372036854775808i64\n    i64 b = -1i64\n    output(a / b)\n    return 0\n";
    let src_i64_rem = "fn int main():\n    i64 a = -9223372036854775808i64\n    i64 b = -1i64\n    output(a % b)\n    return 0\n";

    // Dev mode traps cleanly (SIGILL/non-zero, NOT SIGFPE -8!).
    for (name, src) in [
        ("min_i32_div", src_i32_div),
        ("min_i32_rem", src_i32_rem),
        ("min_i8_div", src_i8_div),
        ("min_i64_div", src_i64_div),
        ("min_i64_rem", src_i64_rem),
    ] {
        let dev = compile_and_run(&format!("{name}_dev"), src, OptLevel::Dev).unwrap();
        assert!(!dev.status.success(), "{name} should trap in Dev");
    }

    // Release modes wrap deterministically with zero UB (MIN / -1 == MIN, MIN % -1 == 0).
    for (tag, opt) in [ALL_OPTS[1], ALL_OPTS[2], ALL_OPTS[3]] {
        let o1 = compile_and_run(&format!("i32d_{tag}"), src_i32_div, opt).unwrap();
        assert!(o1.status.success());
        assert_eq!(String::from_utf8_lossy(&o1.stdout), "-2147483648\n");

        let o2 = compile_and_run(&format!("i32r_{tag}"), src_i32_rem, opt).unwrap();
        assert!(o2.status.success());
        assert_eq!(String::from_utf8_lossy(&o2.stdout), "0\n");

        let o3 = compile_and_run(&format!("i8d_{tag}"), src_i8_div, opt).unwrap();
        assert!(o3.status.success());
        assert_eq!(String::from_utf8_lossy(&o3.stdout), "-128\n");

        let o4 = compile_and_run(&format!("i64d_{tag}"), src_i64_div, opt).unwrap();
        assert!(o4.status.success());
        assert_eq!(String::from_utf8_lossy(&o4.stdout), "-9223372036854775808\n");

        let o5 = compile_and_run(&format!("i64r_{tag}"), src_i64_rem, opt).unwrap();
        assert!(o5.status.success());
        assert_eq!(String::from_utf8_lossy(&o5.stdout), "0\n");
    }
}

#[test]
fn char_and_float_formatting_and_strict_parsing() {
    let src = r#"fn int main():
    char c = 'A'
    char u = 'é'
    output(c)
    output(str(c))
    output("ch={c}")
    output(u)
    output(str(u))
    output("u={u}")
    output(str(10000000000000000.0))
    output(str(-3.5))
    output(str(0.0))
    output(str(0.0 / 0.0))
    output(str(1.0 / 0.0))
    output(str(-1.0 / 0.0))
    output(str(0.1234567))
    output(int("42"))
    output(i64("-9223372036854775808"))
    output(i8("-128"))
    output(i8("127"))
    output(u8("255"))
    return 0
"#;
    let expected = [
        "A", "A", "ch=A", "é", "é", "u=é", "1e+16", "-3.5", "0", "nan", "inf", "-inf", "0.1234567",
        "42", "-9223372036854775808", "-128", "127", "255",
    ]
    .join("\n")
        + "\n";
    let out = compile_and_run("fmt_parse", src, OptLevel::ReleaseO2).expect("compile failed");
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);

    // Overflow, narrow truncation, leading whitespace, and negative uint must abort loudly.
    for (name, bad) in [
        ("int_ovf", "fn int main():\n    output(int(\"9999999999999999999999999\"))\n    return 0\n"),
        ("int_i32_ovf", "fn int main():\n    output(int(\"-9223372036854775808\"))\n    return 0\n"),
        ("i8_ovf", "fn int main():\n    output(i8(\"999\"))\n    return 0\n"),
        ("u8_ovf", "fn int main():\n    output(u8(\"300\"))\n    return 0\n"),
        ("uint_neg", "fn int main():\n    output(uint(\" -1\"))\n    return 0\n"),
        ("int_ws", "fn int main():\n    output(int(\" 42\"))\n    return 0\n"),
        ("float_ws", "fn int main():\n    output(float(\" 1.5\"))\n    return 0\n"),
        ("float_hex", "fn int main():\n    output(float(\"0x1p0\"))\n    return 0\n"),
    ] {
        let rr = compile_and_run(name, bad, OptLevel::ReleaseO2).expect("compile failed");
        assert!(!rr.status.success(), "{name} must abort instead of returning silent garbage");
    }
}

#[test]
fn const_folding_type_aliases_with_generics_and_interp_escapes() {
    let src = r#"import artha.core.option
import artha.alloc.box
import artha.alloc.vec

type Score = i32
const Score BONUS = 10
const int NEG_DIV = -10 / 3
const int NEG_REM = -10 % 3
const int NEG_SHR = -8 >> 1
const bool C_AND = true and false
const bool C_OR = false or true
const bool C_LT = -5 < 3
const bool C_EQ = 4 == 4

fn char echo_char(char c):
    return c

fn int main():
    Option[Score] o = Option::[Score].Some(BONUS)
    Box[Score] b = Box::[Score].new(26)
    Vec[Score] v = Vec::[Score].new()
    v.push(b.get())
    match(o):
        case Option.Some(x):
            output(x, v.len)
        case Option.None:
            output(0)
    output(NEG_DIV, NEG_REM, NEG_SHR)
    output(C_AND, C_OR, C_LT, C_EQ)
    output("\x41 {BONUS}")
    output("v={echo_char('}')}")
    return 0
"#;
    let out = compile_and_run("const_gen_interp", src, OptLevel::Dev).expect("compile failed");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "10 1\n-3 -1 -4\nfalse true true true\nA 10\nv=}\n"
    );
}

#[test]
fn compound_index_evaluates_once_and_grow_i64_oob_traps() {
    let src = r#"fn int next(inout int c):
    c++
    return c - 1

fn int main():
    int c1 = 0
    int[3] a = [10, 20, 30]
    a[next(c1)] += 5
    int c2 = 0
    int[] g = [10, 20, 30]
    g[next(c2)] += 5
    output(c1, a[0], a[1], a[2])
    output(c2, g[0], g[1], g[2])
    return 0
"#;
    for (tag, opt) in ALL_OPTS {
        let out = compile_and_run(&format!("cmp_idx_{tag}"), src, opt).expect("compile failed");
        assert!(out.status.success(), "opt={tag}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "1 15 20 30\n1 15 20 30\n",
            "opt={tag}"
        );
    }

    // Large i64 index must trap out-of-bounds instead of wrapping to 0 via i32 truncation.
    let oob_src = "fn int main():\n    int[] xs = [10, 20, 30]\n    output(xs[4294967296i64])\n    return 0\n";
    let oob = compile_and_run("grow_i64_oob", oob_src, OptLevel::ReleaseO2).expect("compile failed");
    assert!(!oob.status.success(), "expected OOB trap for 4294967296i64");
}

#[test]
fn invalid_ops_const_overflow_and_for_bugs_report_clean_diagnostics() {
    let cases = [
        ("float_rem", "fn int main():\n    output(5.0 % 2.0)\n    return 0\n", "E0369"),
        (
            "struct_eq",
            "struct P:\n    int x\nfn int main():\n    P a = P(x: 1)\n    P b = P(x: 1)\n    output(a == b)\n    return 0\n",
            "E0369",
        ),
        (
            "array_eq",
            "fn int main():\n    int[2] a = [1, 2]\n    int[2] b = [1, 2]\n    output(a == b)\n    return 0\n",
            "E0369",
        ),
        (
            "payload_enum_eq",
            "enum E:\n    A(int)\n    B\nfn int main():\n    E a = E.A(1)\n    E b = E.A(1)\n    output(a == b)\n    return 0\n",
            "E0369",
        ),
        (
            "slice_eq",
            "fn int main():\n    int[2] a = [1, 2]\n    Slice[int] s1 = a.as_slice()\n    Slice[int] s2 = a.as_slice()\n    output(s1 == s2)\n    return 0\n",
            "E0369",
        ),
        (
            "for_wrong_var",
            "fn int main():\n    int j = 0\n    for i in (0, 3, j++):\n        output(i)\n    return 0\n",
            "E0308",
        ),
        (
            "for_neg_step",
            "fn int main():\n    for i in (0, 3, i += -1):\n        output(i)\n    return 0\n",
            "E0308",
        ),
        (
            "const_i8_ovf",
            "const i8 BIG = 100 + 100\nfn int main():\n    output(BIG)\n    return 0\n",
            "E0008",
        ),
        (
            "const_u8_under",
            "const u8 Z = 1u8 - 2u8\nfn int main():\n    output(Z)\n    return 0\n",
            "E0008",
        ),
        (
            "const_shift_oob",
            "const int X = 1 << 32\nfn int main():\n    output(X)\n    return 0\n",
            "E0008",
        ),
        (
            "const_div_zero",
            "const int X = 10 / 0\nfn int main():\n    output(X)\n    return 0\n",
            "E0008",
        ),
    ];

    for (name, src, code) in cases {
        let err = compile_and_run(name, src, OptLevel::Dev).unwrap_err();
        assert!(
            err.contains(code),
            "case '{name}' expected {code}, got:\n{err}"
        );
        assert!(
            !err.contains("LLVMVerifyModule"),
            "case '{name}' leaked LLVM verifier error instead of clean diagnostic:\n{err}"
        );
    }
}
