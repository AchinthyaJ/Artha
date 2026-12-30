//! Dedicated regression suite for the 7 safety/compiler defects discovered
//! during the stdlib expansion plus dead-code elimination / selective linking.

use artha_driver::timings::Timings;
use artha_driver::{compile_file, compile_file_with_sanitize, CompileOptions, OptLevel, SanitizeFlags};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_dir(name: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("artha_safety_reg_{}_{}_{}", std::process::id(), id, name));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn compile_and_run(name: &str, src: &str, opt: OptLevel, sanitize: SanitizeFlags, cgu: Option<usize>) -> (String, Timings) {
    let dir = unique_dir(name);
    let src_path = dir.join("main.artha");
    let bin_path = dir.join("main");
    std::fs::write(&src_path, src).unwrap();

    if let Some(n) = cgu {
        std::env::set_var("ARTHA_CGU", n.to_string());
    } else {
        std::env::remove_var("ARTHA_CGU");
    }

    let opts = CompileOptions {
        input: src_path,
        output: bin_path.clone(),
        opt,
        target_cpu: "x86-64".to_owned(),
        verify_ir: true,
        emit_air: false,
        emit_llvm: false,
        emit_obj: false,
        timings: false,
        timings_json: false,
        verbose_errors: true,
    };
    let mut timings = Timings::start();
    let res = compile_file_with_sanitize(&opts, sanitize, &mut timings);
    std::env::remove_var("ARTHA_CGU");
    if let Err(e) = res {
        let _ = std::fs::remove_dir_all(&dir);
        panic!("compile failed for {name}:\n{e}");
    }

    let out = Command::new(&bin_path)
        .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
        .env("LSAN_OPTIONS", "exitcode=23")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{name} failed (status={:?})\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (String::from_utf8_lossy(&out.stdout).into_owned(), timings)
}

#[test]
fn defect1_payload_enum_match_no_double_free() {
    let src = r#"
import artha.core.option
import artha.alloc.vec

enum Pair:
    Two(Vec[i64], Vec[i64])
    Empty

fn int main():
    Vec[i64] a = Vec::[i64].new()
    a.push(10i64)
    a.push(20i64)
    Vec[i64] b = Vec::[i64].new()
    b.push(30i64)
    Pair p = Pair.Two(move a, move b)
    i64 sum = 0i64
    match(p):
        case Pair.Two(first, _):
            sum = first.len as i64
        case Pair.Empty:
            sum = -1i64
    output(sum)
    return 0
"#;
    let (stdout, _) = compile_and_run("defect1", src, OptLevel::ReleaseO2, SanitizeFlags::default(), None);
    assert_eq!(stdout.trim(), "2");
}

#[test]
fn defect2_rvalue_match_scrutinee_wildcard_no_leak() {
    let src = r#"
import artha.core.option
import artha.toml as tmod

fn int main():
    int ok = 0
    int i = 0
    while(i < 50):
        match(tmod.parse("a = 1\nb = \"hello\"\n")):
            case Result.Ok(_):
                ok += 1
            case Result.Err(_):
                ok -= 100
        match(tmod.parse("")):
            case Result.Ok(_):
                ok += 1
            case Result.Err(_):
                ok -= 100
        i += 1
    output(ok)
    return 0
"#;
    let (stdout, _) = compile_and_run("defect2", src, OptLevel::ReleaseO2, SanitizeFlags::default(), None);
    assert_eq!(stdout.trim(), "100");
}

#[test]
fn defect3_owned_temp_let_arg_no_leak() {
    let src = r#"
import artha.core.option
import artha.collections

fn int main():
    HashMapStr[i64] m = HashMapStr::[i64].new()
    i64 i = 0i64
    while(i < 200i64):
        m.insert("key_{i}", i * 3i64)
        i += 1i64
    output(m.len())
    return 0
"#;
    let (stdout, _) = compile_and_run("defect3", src, OptLevel::ReleaseO2, SanitizeFlags::default(), None);
    assert_eq!(stdout.trim(), "200");
}

#[test]
fn defect4_user_fn_rename_no_libc_hijack_multi_cgu() {
    let src = r#"
import artha.core.option
import artha.fs

fn int rename(int x):
    return x + 41

fn int main():
    int v = rename(1)
    bool ex = exists("/nonexistent_artha_safety_reg_file_xyz")
    if(ex):
        output(-1)
    else:
        output(v)
    return 0
"#;
    let (stdout, _) = compile_and_run("defect4", src, OptLevel::ReleaseO2, SanitizeFlags::default(), Some(2));
    assert_eq!(stdout.trim(), "42");
}

#[test]
fn defect5_zst_enum_payload_extract_verifies() {
    let src = r#"
import artha.core.option
import artha.fs

fn Result[(), IoError] ok_unit():
    return Result::[(), IoError].Ok(())

fn Option[()] some_unit():
    return Option::[()].Some(())

fn int main():
    int acc = 0
    match(ok_unit()):
        case Result.Ok(_):
            acc += 10
        case Result.Err(_):
            acc -= 1
    match(some_unit()):
        case Option.Some(_):
            acc += 5
        case Option.None:
            acc -= 1
    output(acc)
    return 0
"#;
    let (stdout, _) = compile_and_run("defect5", src, OptLevel::Dev, SanitizeFlags::default(), None);
    assert_eq!(stdout.trim(), "15");
}

#[test]
fn defect6_duplicate_extern_c_across_modules() {
    let src = r#"
import artha.core.option
import artha.time
import artha.std.time as stime
import artha.collections
import artha.fs

fn int main():
    Instant t1 = Instant.now()
    u64 t2 = stime.monotonic_ns()
    HashMapU64[i64] m = HashMapU64::[i64].new()
    m.insert(7u64, 99i64)
    if(t1.as_nanos() > 0u64 and t2 > 0u64 and m.contains_key(7u64)):
        output(1)
    else:
        output(0)
    return 0
"#;
    let (stdout, _) = compile_and_run("defect6", src, OptLevel::ReleaseO2, SanitizeFlags::default(), None);
    assert_eq!(stdout.trim(), "1");
}

#[test]
fn defect7_channel_from_raw_cloned_safe() {
    let src = r#"
import artha.core.option
import artha.thread

fn *mut u8 producer(*mut u8 ctx):
    ChannelI64 ch = ChannelI64.from_raw_cloned(ctx)
    i64 i = 1i64
    while(i <= 100i64):
        ch.send(i)
        i += 1i64
    ch.close()
    return 0 as *mut u8

fn int main():
    ChannelI64 ch = ChannelI64.with_capacity(16usize)
    *mut u8 raw = ch.raw_handle()
    unsafe:
        match(spawn_raw(fn_addr(producer), raw)):
            case Result.Ok(h):
                i64 sum = 0i64
                loop:
                    match(ch.recv()):
                        case Option.Some(v):
                            sum += v
                        case Option.None:
                            break
                JoinHandle hm = move h
                hm.join()
                output(sum)
            case Result.Err(_):
                output(-1)
    return 0
"#;
    let (stdout, _) = compile_and_run("defect7", src, OptLevel::ReleaseO2, SanitizeFlags::default(), None);
    assert_eq!(stdout.trim(), "5050");
}

#[test]
fn dce_unused_stdlib_import_strips_dead_fns_and_shims() {
    let dir = unique_dir("dce_compress");
    let src_path = dir.join("main.artha");
    let bin_path = dir.join("main");
    std::fs::write(
        &src_path,
        "import artha.compress\nfn int main():\n    output(77)\n    return 0\n",
    )
    .unwrap();

    let opts = CompileOptions {
        input: src_path,
        output: bin_path.clone(),
        opt: OptLevel::ReleaseO3,
        target_cpu: "x86-64".to_owned(),
        verify_ir: true,
        emit_air: false,
        emit_llvm: false,
        emit_obj: false,
        timings: false,
        timings_json: false,
        verbose_errors: true,
    };
    let mut timings = Timings::start();
    compile_file(&opts, &mut timings).expect("compile unused import artha.compress");
    assert!(
        timings.counters.air_insts_post < 20,
        "expected DCE to strip dead artha.compress insts, got {}",
        timings.counters.air_insts_post
    );
    assert_eq!(
        timings.counters.native_cache_hits + timings.counters.native_cache_misses,
        0,
        "expected zero native shims to be compiled/linked for unused import"
    );
    assert!(
        timings.counters.binary_bytes < 16384,
        "expected tiny binary, got {} bytes",
        timings.counters.binary_bytes
    );
    let out = Command::new(&bin_path).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "77");
}
