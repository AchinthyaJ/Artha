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
    let d = std::env::temp_dir().join(format!("artha_step2_{}_{}", std::process::id(), name));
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
fn generic_growable_arrays_byte_buffers_writes_and_slices() {
    let src = r#"import artha.bytes

fn u32 sum_slice(Slice[u8] s):
    u32 acc = 0u32
    for b in (s):
        acc += b as u32
    return acc

fn zero_first(MutSlice[u8] s):
    if(s.length > 0usize):
        s[0usize] = 0u8

fn main():
    int[] xs = [10, 20, 30]
    xs[1] = 25
    xs[2] += 5
    xs[0]++
    int rem = xs.remove(1)
    output(xs.length, xs[0], xs[1], rem, xs.contains(35), xs.contains(25))

    u8[] buf = []
    push_u16_le(buf, 513u16)
    push_u32_le(buf, 305419896u32)
    Slice[u8] sv = buf.as_slice()
    u32 v = read_u32_le(sv, 2usize)
    u32 total = sum_slice(sv)
    zero_first(buf.as_mut_slice())
    output(buf.length, v, total, buf[0])
"#;
    for (tag, opt) in ALL_OPTS {
        let out = compile_and_run_src(&format!("grow_{tag}"), src, opt).expect("grow compile failed");
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "2 11 35 25 true false\n6 305419896 279 0\n",
            "opt={tag}"
        );
    }

    // Slice from growable array must still respect ADR-006 non-escaping rule (E0411).
    let e = compile_and_run_src(
        "grow_slice_escape",
        "fn Slice[u8] bad():\n    u8[] b = [1u8]\n    return b.as_slice()\nfn main():\n    output(1)\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e.contains("E0411"), "expected E0411, got: {e}");
}

#[test]
fn return_and_generic_inference_and_conversions() {
    let src = r#"fn id[T](T x):
    return x

struct Pair[A, B]:
    A first
    B second

fn mul2(int x):
    return x * 2

fn add(int a, int b):
    return mul2(a) + b

fn main():
    int a = add(3, 4)
    int b = id(42)
    f64 c = id(2.5)
    Pair[int, f64] p = Pair(first: 7, second: 1.5)
    int n = int("123")
    uint u = uint("45")
    float f = float("3.5")
    str s1 = str(-987)
    str s2 = str(true)
    str s3 = str('Z')
    str s4 = str(2.25)
    output(a, b, c, p.first, p.second, n, u, f, s1, s2, s3, s4)
"#;
    for (tag, opt) in ALL_OPTS {
        let out = compile_and_run_src(&format!("infer_{tag}"), src, opt).expect("infer compile failed");
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "10 42 2.5 7 1.5 123 45 3.5 -987 true Z 2.25\n",
            "opt={tag}"
        );
    }

    // Invalid string -> int conversion must abort loudly instead of fabricating 0!
    let bad = compile_and_run_src(
        "parse_bad",
        "fn main():\n    int n = int(\"not_a_number\")\n    output(n)\n",
        OptLevel::ReleaseO2,
    )
    .expect("parse_bad compile failed");
    assert!(!bad.status.success(), "expected non-zero exit on invalid int(\"not_a_number\")");

    // Unannotated recursive function must fail with E0308 + explicit return type hint.
    let e = compile_and_run_src(
        "rec_infer_err",
        "fn fact(int n):\n    if(n <= 1):\n        return 1\n    return n * fact(n - 1)\nfn main():\n    output(fact(5))\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e.contains("E0308"), "expected E0308, got: {e}");
}

#[test]
fn module_aliases_type_aliases_and_top_consts() {
    let dir = temp_dir("aliases");
    let lib = dir.join("mathlib.artha");
    let main_p = dir.join("main.artha");
    let bin = dir.join("main.bin");

    fs::write(
        &lib,
        r#"pub type Score = i32
pub const int LIMIT = 50
const int SECRET = 99

pub fn int double_it(int x):
    return x * 2

fn int hidden():
    return 1
"#,
    )
    .unwrap();

    fs::write(
        &main_p,
        r#"import mathlib as m
import mathlib (Score)

type LocalId = u16
const int OFFSET = 7

fn main():
    Score s = m.double_it(m.LIMIT) + OFFSET
    LocalId id = 12u16
    output(s, id)
"#,
    )
    .unwrap();

    let mut t = Timings::start();
    compile_file(
        &CompileOptions {
            input: main_p,
            output: bin.clone(),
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
    )
    .expect("alias compile failed");
    let out = Command::new(&bin).output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "107 12\n");

    // Calling private function through module alias must still fail with E0603.
    let priv_p = dir.join("priv.artha");
    fs::write(&priv_p, "import mathlib as m\nfn main():\n    output(m.hidden())\n").unwrap();
    let mut t2 = Timings::start();
    let err = compile_file(
        &CompileOptions {
            input: priv_p,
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
        &mut t2,
    )
    .unwrap_err();
    let _ = fs::remove_dir_all(&dir);
    assert!(err.contains("E0603"), "expected E0603, got: {err}");
}

#[test]
fn filesystem_and_loopback_networking_foundation() {
    let dir = temp_dir("fs_net");
    let test_file = dir.join("payload.bin");
    let port: u16 = 39481 + (std::process::id() as u16 % 1000);
    let src = format!(
        r#"import artha.fs
import artha.net
import artha.bytes

fn main():
    u8[] data = [65u8, 114u8, 116u8, 104u8, 97u8]
    match(write_bytes("{path}", data.as_slice())):
        case Result.Ok(n):
            output("wrote", n)
        case Result.Err(_):
            output("write_err")
    output("exists", exists("{path}"))
    u8[] back = []
    match(read_into("{path}", back)):
        case Result.Ok(n):
            output("read", n, eq_bytes(data.as_slice(), back.as_slice()))
        case Result.Err(_):
            output("read_err")

    int lfd = -1
    match(tcp_listen_loopback({port}u16)):
        case Result.Ok(fd):
            lfd = fd
        case Result.Err(_):
            output("listen_err")
            return
    int cfd = -1
    match(tcp_connect_loopback({port}u16)):
        case Result.Ok(fd):
            cfd = fd
        case Result.Err(_):
            tcp_close(lfd)
            output("conn_err")
            return
    int afd = -1
    match(tcp_accept(lfd)):
        case Result.Ok(fd):
            afd = fd
        case Result.Err(_):
            tcp_close(cfd)
            tcp_close(lfd)
            output("accept_err")
            return
    match(tcp_write_all(cfd, data.as_slice())):
        case Result.Ok(n):
            output("sent", n)
        case Result.Err(_):
            output("send_err")
    u8[] rbuf = [0u8, 0u8, 0u8, 0u8, 0u8]
    match(tcp_read_some(afd, rbuf.as_mut_slice())):
        case Result.Ok(n):
            output("recv", n, eq_bytes(data.as_slice(), rbuf.as_slice()))
        case Result.Err(_):
            output("recv_err")
    tcp_close(afd)
    tcp_close(cfd)
    tcp_close(lfd)
"#,
        path = test_file.display(),
        port = port
    );
    let sp = dir.join("main.artha");
    let bp = dir.join("main.bin");
    fs::write(&sp, src).unwrap();
    let mut t = Timings::start();
    compile_file(
        &CompileOptions {
            input: sp,
            output: bp.clone(),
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
    )
    .expect("fs_net compile failed");
    let out = Command::new(&bp).output().unwrap();
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "fs_net failed: {:?}", out.status);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "wrote 5\nexists true\nread 5 true\nsent 5\nrecv 5 true\n"
    );
}
