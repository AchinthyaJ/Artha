//! Phase A regression tests (Memory safety, resource management, ABI, Drop, ZST,
//! OOM injection, and direct Artha-code sanitizer instrumentation).

use artha_driver::timings::Timings;
use artha_driver::{compile_file, compile_file_with_sanitize, CompileOptions, OptLevel, SanitizeFlags};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("artha_pa_{}_{}", std::process::id(), name));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn opts_for(input: PathBuf, output: PathBuf, opt: OptLevel) -> CompileOptions {
    CompileOptions {
        input,
        output,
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
    }
}

fn compile_and_run_san(
    name: &str,
    src: &str,
    opt: OptLevel,
    sanitize: SanitizeFlags,
) -> Result<std::process::Output, String> {
    let dir = temp_dir(name);
    let sp = dir.join("main.artha");
    let bp = dir.join("main.bin");
    fs::write(&sp, src).unwrap();
    let mut t = Timings::start();
    let res = compile_file_with_sanitize(&opts_for(sp, bp.clone(), opt), sanitize, &mut t);
    if let Err(e) = res {
        let _ = fs::remove_dir_all(&dir);
        return Err(e);
    }
    let out = Command::new(&bp).output().unwrap();
    let _ = fs::remove_dir_all(&dir);
    Ok(out)
}

fn compile_and_run(name: &str, src: &str, opt: OptLevel) -> Result<std::process::Output, String> {
    compile_and_run_san(name, src, opt, SanitizeFlags::default())
}

#[test]
fn enum_in_struct_and_payload_enum_abi() {
    let src = r#"enum Small:
    None
    Some(i32)

struct SmallHolder:
    i32 tag
    Small val

enum Val:
    Empty
    Num(i64)
    Pair(i64, i64)

struct Holder:
    i32 tag
    Val val

fn i32 read_small(SmallHolder sh):
    match(sh.val):
        case Small.None:
            return -1
        case Small.Some(v):
            return sh.tag + v
    return -2

fn SmallHolder make_small(i32 t, i32 v):
    return SmallHolder(tag: t, val: Small.Some(v))

fn i64 read_holder(Holder h):
    match(h.val):
        case Val.Empty:
            return 0i64
        case Val.Num(x):
            return x
        case Val.Pair(a, b):
            return a + b
    return -1i64

fn Holder make_holder(i64 x):
    return Holder(tag: 7, val: Val.Pair(x, x + 10i64))

fn main():
    SmallHolder sh = make_small(3, 39)
    Holder h = make_holder(32i64)
    output(read_small(sh), h.tag, read_holder(h))
"#;
    for opt in [OptLevel::Dev, OptLevel::ReleaseO2] {
        let out = compile_and_run(&format!("enum_holder_{opt:?}"), src, opt)
            .expect("enum-in-struct compile failed");
        assert!(out.status.success(), "opt={opt:?} status={:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "42 7 74\n", "opt={opt:?}");
    }
}

#[test]
fn reverse_field_drop_and_deferred_init_drop() {
    let src = r#"struct Track:
    int id

impl Track:
    fn Self new(int id):
        output("new", id)
        return Self(id: id)

    fn drop(inout self):
        output("drop", self.id)

struct Pair:
    Track first
    Track second

fn deferred():
    Track d
    d = Track.new(99)
    output("def_body")

fn main():
    Pair p = Pair(first: Track.new(1), second: Track.new(2))
    deferred()
    output("end")
"#;
    let out = compile_and_run("rev_drop", src, OptLevel::Dev).expect("compile failed");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let expected = "\
new 1
new 2
new 99
def_body
drop 99
end
drop 2
drop 1
";
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn vec_and_box_with_capacity_overflow_must_not_wrap() {
    // 2305843009213693952 * 8 == 0 (wraps in u64!)
    let src = r#"import artha.alloc.vec

fn main():
    Vec[u64] v = Vec::[u64].with_capacity(2305843009213693952usize)
    v.push(42u64)
    output(v.len)
"#;
    let out = compile_and_run("vec_ovf", src, OptLevel::ReleaseO2).expect("compile failed");
    assert!(
        !out.status.success(),
        "expected abort on size overflow, got stdout={:?}",
        String::from_utf8_lossy(&out.stdout)
    );

    let try_src = r#"import artha.alloc.vec

fn main():
    match(Vec::[u64].try_with_capacity(2305843009213693952usize)):
        case Result.Ok(_):
            output("bad_ok")
        case Result.Err(e):
            match(e):
                case AllocError.Overflow:
                    output("overflow")
                case AllocError.OutOfMemory:
                    output("oom")
"#;
    let out2 = compile_and_run("vec_try_ovf", try_src, OptLevel::ReleaseO2).expect("compile failed");
    assert!(out2.status.success(), "stderr={}", String::from_utf8_lossy(&out2.stderr));
    assert_eq!(String::from_utf8_lossy(&out2.stdout), "overflow\n");
}

#[test]
fn non_copy_deref_and_vec_get_rejected() {
    let src = r#"import artha.alloc.vec

struct Track:
    int id

impl Track:
    fn drop(inout self):
        output("drop", self.id)

fn main():
    Vec[Track] v = Vec::[Track].new()
    v.push(Track(id: 1))
    Option[Track] o = v.get(0usize)
    output("bad")
"#;
    let err = compile_and_run("vec_non_copy_get", src, OptLevel::Dev)
        .expect_err("expected compile error for copying non-Copy element via Vec.get");
    assert!(err.contains("E0401"), "expected E0401, got: {err}");

    let box_src = r#"import artha.alloc.box

struct Track:
    int id

impl Track:
    fn drop(inout self):
        output("drop", self.id)

fn main():
    Box[Track] b = Box::[Track].new(Track(id: 1))
    Track t = b.get()
    output("bad")
"#;
    let err_box = compile_and_run("box_non_copy_get", box_src, OptLevel::Dev)
        .expect_err("expected compile error for copying non-Copy element via Box.get");
    assert!(err_box.contains("E0401"), "expected E0401, got: {err_box}");
}

#[test]
fn vec_box_grow_full_drop_lifecycle_and_zst() {
    let src = r#"import artha.alloc.vec
import artha.alloc.box

struct Track:
    int id

impl Track:
    fn drop(inout self):
        output("d", self.id)

struct Empty:
    () u

fn check_vec():
    Vec[Track] v = Vec::[Track].new()
    v.push(Track(id: 1))
    v.push(Track(id: 2))
    v.push(Track(id: 3))
    v.push(Track(id: 4))
    v.push(Track(id: 5))
    v.set(1usize, Track(id: 20))
    v.swap(0usize, 4usize)
    match(v.pop()):
        case Option.Some(t):
            output("pop", t.id)
        case Option.None:
            output("pop_none")
    match(v.remove(1usize)):
        case Option.Some(t):
            output("rem", t.id)
        case Option.None:
            output("rem_none")
    match(v.swap_remove(0usize)):
        case Option.Some(t):
            output("srem", t.id)
        case Option.None:
            output("srem_none")
    v.clear()
    output("after_clear", v.len)
    v.push(Track(id: 9))
    v.push(Track(id: 10))
    output("end_vec")

fn check_box():
    Box[Track] b = Box::[Track].new(Track(id: 50))
    b.set(Track(id: 51))
    Track inner = (move b).into_inner()
    output("box_inner", inner.id)

fn check_grow():
    Track[] g = []
    g.add(Track(id: 70))
    g.add(Track(id: 71))
    Track r = g.remove(0i64)
    output("grow_rem", r.id)
    g.clear()
    g.add(Track(id: 72))
    output("end_grow")

fn check_zst():
    Vec[Empty] zv = Vec::[Empty].new()
    zv.push(Empty(u: ()))
    zv.push(Empty(u: ()))
    Box[Empty] zb = Box::[Empty].new(Empty(u: ()))
    output("zst", zv.len)

fn main():
    check_vec()
    check_box()
    check_grow()
    check_zst()
"#;
    let out = compile_and_run_san("drop_lifecycle", src, OptLevel::ReleaseO2, SanitizeFlags {
        address: true,
        undefined: false,
        thread: false,
    })
    .expect("ASan drop lifecycle compile failed");
    assert!(
        out.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let expected = "\
d 2
pop 1
d 1
rem 20
d 20
srem 5
d 5
d 3
d 4
after_clear 0
end_vec
d 10
d 9
d 50
box_inner 51
d 51
grow_rem 70
d 71
end_grow
d 70
d 72
zst 2
";
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn net_send_to_closed_peer_returns_err_instead_of_sigpipe_and_raii() {
    let port: u16 = 43500 + (std::process::id() as u16 % 1000);
    let src = format!(
        r#"import artha.net
import artha.core.option

fn main():
    match(tcp_listener_loopback({port}u16)):
        case Result.Err(_):
            output("listen_err")
            return
        case Result.Ok(listener):
            match(tcp_stream_connect_loopback({port}u16)):
                case Result.Err(_):
                    output("conn_err")
                    return
                case Result.Ok(client):
                    match(listener.accept()):
                        case Result.Err(_):
                            output("accept_err")
                            return
                        case Result.Ok(mut_srv):
                            // Close peer, send repeatedly to verify EPIPE instead of SIGPIPE.
                            TcpStream srv = move mut_srv
                            srv.close_now()
                            u8[] msg = [1u8, 2u8, 3u8, 4u8]
                            bool got_err = false
                            int i = 0
                            while(i < 16 and not got_err):
                                match(client.write_all(msg.as_slice())):
                                    case Result.Ok(_):
                                        i += 1
                                    case Result.Err(_):
                                        got_err = true
                            output("got_err", got_err)
"#
    );
    let out = compile_and_run("net_sigpipe", &src, OptLevel::ReleaseO2).expect("compile failed");
    assert!(
        out.status.success(),
        "process killed (likely SIGPIPE): {:?}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "got_err true\n");
}

#[test]
fn artha_sanitizers_detect_deliberate_violations() {
    // 1. Deliberate heap-buffer-overflow in Artha code caught by ASan!
    let asan_src = r#"extern "C":
    fn *mut u8 malloc(usize size)
    fn free(*mut u8 ptr)

fn main():
    unsafe:
        *mut u8 p = malloc(4usize)
        *(p.add(16usize)) = 99u8
        free(p)
    output("unreachable")
"#;
    let asan_out = compile_and_run_san(
        "asan_oob",
        asan_src,
        OptLevel::ReleaseO2,
        SanitizeFlags { address: true, undefined: false, thread: false },
    )
    .expect("ASan compile failed");
    let asan_err = String::from_utf8_lossy(&asan_out.stderr);
    assert!(!asan_out.status.success(), "ASan failed to catch Artha heap-buffer-overflow!");
    assert!(
        asan_err.contains("AddressSanitizer"),
        "expected AddressSanitizer diagnostic in stderr, got: {asan_err}"
    );

    // 2. Deliberate integer overflow in Artha at O2 caught by --sanitize=undefined!
    let ubsan_src = r#"fn i32 boom(i32 a, i32 b):
    return a + b

fn main():
    output(boom(2147483647, 1))
"#;
    let ubsan_out = compile_and_run_san(
        "ubsan_ovf",
        ubsan_src,
        OptLevel::ReleaseO2,
        SanitizeFlags { address: false, undefined: true, thread: false },
    )
    .expect("UBSan compile failed");
    assert!(
        !ubsan_out.status.success(),
        "--sanitize=undefined failed to trap i32 overflow at O2! stdout={:?}",
        String::from_utf8_lossy(&ubsan_out.stdout)
    );

    // 3. Incompatible ASan + TSan combination rejected loudly!
    let dir = temp_dir("asan_tsan_conflict");
    let sp = dir.join("main.artha");
    let bp = dir.join("main.bin");
    fs::write(&sp, "fn main():\n    output(1)\n").unwrap();
    let mut t = Timings::start();
    let conflict = compile_file_with_sanitize(
        &opts_for(sp, bp, OptLevel::Dev),
        SanitizeFlags { address: true, undefined: false, thread: true },
        &mut t,
    )
    .expect_err("ASan+TSan conflict must fail");
    let _ = fs::remove_dir_all(&dir);
    assert!(conflict.contains("address") && conflict.contains("thread"), "got: {conflict}");

    // 4. Smoke-verify TSan instrumentation builds and runs clean on single-threaded Artha code.
    let tsan_out = compile_and_run_san(
        "tsan_smoke",
        "fn main():\n    output(42)\n",
        OptLevel::ReleaseO2,
        SanitizeFlags { address: false, undefined: false, thread: true },
    )
    .expect("TSan compile failed");
    assert!(
        tsan_out.status.success(),
        "TSan smoke failed: {:?}\nstderr={}",
        tsan_out.status,
        String::from_utf8_lossy(&tsan_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&tsan_out.stdout), "42\n");
}

#[test]
fn oom_injection_recovers_cleanly_without_corrupting_vec_or_box() {
    let dir = temp_dir("oom_inject");
    let hook_c = dir.join("oom.c");
    let hook_so = dir.join("liboom.so");
    // Real-symbol LD_PRELOAD allocator hook: fails malloc/realloc once call count reaches OOM_FAIL_AT.
    fs::write(
        &hook_c,
        r#"#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdlib.h>
#include <errno.h>

static int counter = 0;
static int fail_at = -1;
static int inited = 0;

static void init_cfg(void) {
    if (!inited) {
        inited = 1;
        const char *env = getenv("OOM_FAIL_AT");
        if (env) fail_at = atoi(env);
    }
}

void *malloc(size_t size) {
    static void *(*real_malloc)(size_t) = NULL;
    if (!real_malloc) real_malloc = dlsym(RTLD_NEXT, "malloc");
    init_cfg();
    if (fail_at >= 0 && counter++ >= fail_at) {
        errno = ENOMEM;
        return NULL;
    }
    return real_malloc(size);
}

void *realloc(void *ptr, size_t size) {
    static void *(*real_realloc)(void *, size_t) = NULL;
    if (!real_realloc) real_realloc = dlsym(RTLD_NEXT, "realloc");
    init_cfg();
    if (fail_at >= 0 && counter++ >= fail_at) {
        errno = ENOMEM;
        return NULL;
    }
    return real_realloc(ptr, size);
}
"#,
    )
    .unwrap();
    let cc = Command::new("clang")
        .args(["-shared", "-fPIC", "-O2", "-ldl"])
        .arg(&hook_c)
        .arg("-o")
        .arg(&hook_so)
        .output()
        .expect("clang failed to build liboom.so");
    assert!(cc.status.success(), "liboom.so build failed: {}", String::from_utf8_lossy(&cc.stderr));

    // Fail call 2 (Box succeeds, first Vec realloc succeeds, second Vec.try_reserve fails
    // while keeping existing element 10 intact!). Perform all allocations before printf
    // so libc's stdout buffer allocation doesn't perturb the hook counter.
    let src = r#"import artha.alloc.vec
import artha.alloc.box

fn main():
    int box_val = -1
    match(Box::[i64].try_new(99i64)):
        case Result.Err(_):
            box_val = -1
        case Result.Ok(b):
            box_val = b.get() as int
    Vec[i64] v = Vec::[i64].new()
    int stage = 0
    int kept = -1
    match(v.try_push(10i64)):
        case Result.Err(_):
            stage = 1
        case Result.Ok(_):
            match(v.try_reserve(64usize)):
                case Result.Err(_):
                    stage = 2
                    match(v.get(0usize)):
                        case Option.Some(x):
                            kept = x as int
                        case Option.None:
                            kept = -999
                case Result.Ok(_):
                    stage = 3
    output(box_val, stage, v.len, kept)
"#;
    let sp = dir.join("main.artha");
    let bp = dir.join("main.bin");
    fs::write(&sp, src).unwrap();
    let mut t = Timings::start();
    compile_file(&opts_for(sp, bp.clone(), OptLevel::ReleaseO2), &mut t).expect("compile failed");

    // Fail call 0 (Box.try_new malloc fails, then Vec.try_push realloc fails cleanly).
    let r0 = Command::new(&bp)
        .env("LD_PRELOAD", &hook_so)
        .env("OOM_FAIL_AT", "0")
        .output()
        .unwrap();
    assert!(r0.status.success(), "stderr={}", String::from_utf8_lossy(&r0.stderr));
    assert_eq!(String::from_utf8_lossy(&r0.stdout), "-1 1 0 -1\n");

    // Fail call 2 (Box succeeds, first Vec realloc succeeds, second Vec.try_reserve fails
    // while keeping existing element 10 intact!).
    let r2 = Command::new(&bp)
        .env("LD_PRELOAD", &hook_so)
        .env("OOM_FAIL_AT", "2")
        .output()
        .unwrap();
    let _ = fs::remove_dir_all(&dir);
    assert!(r2.status.success(), "stderr={}", String::from_utf8_lossy(&r2.stderr));
    assert_eq!(String::from_utf8_lossy(&r2.stdout), "99 2 1 10\n");
}
