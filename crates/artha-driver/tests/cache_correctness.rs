//! Content-addressed compilation cache correctness, invalidation, and corruption recovery tests.
//!
//! Runs serially with an isolated temp `ARTHA_CACHE_DIR` inside each test to avoid
//! cross-test environment races.

use artha_driver::timings::Timings;
use artha_driver::{compile_file_with_sanitize, CompileOptions, OptLevel, SanitizeFlags};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_dir(name: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("artha_cache_test_{}_{}_{}", std::process::id(), id, name));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn compile_with_env(
    src: &Path,
    out: &Path,
    opt: OptLevel,
    sanitize: SanitizeFlags,
    cache_dir: &Path,
    no_cache: bool,
    stdlib_override: Option<&Path>,
) -> Timings {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("ARTHA_CACHE_DIR", cache_dir);
    if no_cache {
        std::env::set_var("ARTHA_NO_CACHE", "1");
    } else {
        std::env::remove_var("ARTHA_NO_CACHE");
    }
    if let Some(s) = stdlib_override {
        std::env::set_var("ARTHA_STDLIB", s);
    } else {
        std::env::remove_var("ARTHA_STDLIB");
    }

    let opts = CompileOptions {
        input: src.to_path_buf(),
        output: out.to_path_buf(),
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

    std::env::remove_var("ARTHA_NO_CACHE");
    std::env::remove_var("ARTHA_STDLIB");
    if let Err(e) = res {
        panic!("compile failed: {e}");
    }
    timings
}

fn run_stdout(bin: &Path) -> String {
    let out = Command::new(bin).output().unwrap();
    assert!(out.status.success(), "run failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let e = entry.unwrap();
        let ty = e.file_type().unwrap();
        let dp = dst.join(e.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&e.path(), &dp);
        } else {
            std::fs::copy(e.path(), dp).unwrap();
        }
    }
}

#[test]
fn cache_hit_and_invalidations() {
    let dir = unique_dir("lifecycle");
    let cache = dir.join("cache");
    let src = dir.join("app.artha");
    let bin = dir.join("app");

    // Uses artha.compress (native C shim + libz) AND Artha CGU.
    let code_v1 = r#"
import artha.core.option
import artha.compress

fn int main():
    str msg = "hello cached artha world"
    match(gzip_compress(msg.as_slice(), 6)):
        case Result.Ok(z):
            output(111)
        case Result.Err(_):
            output(0)
    return 0
"#;
    std::fs::write(&src, code_v1).unwrap();

    // 1. Cold build populates both native and CGU caches.
    let t1 = compile_with_env(&src, &bin, OptLevel::ReleaseO2, SanitizeFlags::default(), &cache, false, None);
    assert!(t1.counters.native_cache_misses >= 1);
    assert_eq!(t1.counters.native_cache_hits, 0);
    assert!(t1.counters.cgu_cache_misses >= 1);
    assert_eq!(t1.counters.cgu_cache_hits, 0);
    assert_eq!(run_stdout(&bin), "111");

    // 2. Identical rebuild hits both native and CGU caches.
    let t2 = compile_with_env(&src, &bin, OptLevel::ReleaseO2, SanitizeFlags::default(), &cache, false, None);
    assert!(t2.counters.native_cache_hits >= 1);
    assert_eq!(t2.counters.native_cache_misses, 0);
    assert!(t2.counters.cgu_cache_hits >= 1);
    assert_eq!(t2.counters.cgu_cache_misses, 0);
    assert_eq!(run_stdout(&bin), "111");

    // 3. Opt-level change invalidates CGU cache (native shim stays cached).
    let t3 = compile_with_env(&src, &bin, OptLevel::ReleaseO3, SanitizeFlags::default(), &cache, false, None);
    assert!(t3.counters.native_cache_hits >= 1);
    assert!(t3.counters.cgu_cache_misses >= 1);
    assert_eq!(run_stdout(&bin), "111");

    // 4. Source edit invalidates CGU cache and updates executable output.
    let code_v2 = code_v1.replace("output(111)", "output(222)");
    std::fs::write(&src, code_v2).unwrap();
    let t4 = compile_with_env(&src, &bin, OptLevel::ReleaseO2, SanitizeFlags::default(), &cache, false, None);
    assert!(t4.counters.native_cache_hits >= 1);
    assert!(t4.counters.cgu_cache_misses >= 1);
    assert_eq!(run_stdout(&bin), "222");

    // 5. Sanitizer change invalidates BOTH native and CGU caches.
    let asan = SanitizeFlags { address: true, undefined: false, thread: false };
    let t5 = compile_with_env(&src, &bin, OptLevel::ReleaseO2, asan, &cache, false, None);
    assert!(t5.counters.native_cache_misses >= 1);
    assert!(t5.counters.cgu_cache_misses >= 1);
    assert_eq!(run_stdout(&bin), "222");

    // 6. ARTHA_NO_CACHE=1 bypasses cache completely.
    let t6 = compile_with_env(&src, &bin, OptLevel::ReleaseO2, SanitizeFlags::default(), &cache, true, None);
    assert_eq!(t6.counters.native_cache_hits, 0);
    assert_eq!(t6.counters.cgu_cache_hits, 0);
    assert!(t6.counters.native_cache_misses >= 1);
    assert!(t6.counters.cgu_cache_misses >= 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cache_recovers_from_corrupt_entries() {
    let dir = unique_dir("corrupt");
    let cache = dir.join("cache");
    let src = dir.join("app.artha");
    let bin = dir.join("app");
    std::fs::write(&src, "fn int main():\n    output(88)\n    return 0\n").unwrap();

    let t1 = compile_with_env(&src, &bin, OptLevel::ReleaseO2, SanitizeFlags::default(), &cache, false, None);
    assert_eq!(t1.counters.cgu_cache_misses, 1);

    // Corrupt every cached CGU object file.
    let obj_dir = cache.join("obj");
    for entry in std::fs::read_dir(&obj_dir).unwrap() {
        let p = entry.unwrap().path();
        std::fs::write(&p, b"CORRUPT!").unwrap();
    }

    // Compiler must detect invalid ELF header, recompile, and succeed.
    let t2 = compile_with_env(&src, &bin, OptLevel::ReleaseO2, SanitizeFlags::default(), &cache, false, None);
    assert_eq!(t2.counters.cgu_cache_hits, 0);
    assert_eq!(t2.counters.cgu_cache_misses, 1);
    assert_eq!(run_stdout(&bin), "88");

    // Subsequent build hits the freshly repaired cache entry.
    let t3 = compile_with_env(&src, &bin, OptLevel::ReleaseO2, SanitizeFlags::default(), &cache, false, None);
    assert_eq!(t3.counters.cgu_cache_hits, 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn native_cache_invalidates_on_header_change() {
    let dir = unique_dir("hdr_inval");
    let cache = dir.join("cache");
    let stdlib_copy = dir.join("stdlib");
    let repo_stdlib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../stdlib");
    copy_dir_recursive(&repo_stdlib, &stdlib_copy);

    let src = dir.join("app.artha");
    let bin = dir.join("app");
    std::fs::write(
        &src,
        "import artha.core.option\nimport artha.compress\nfn int main():\n    str msg = \"hi\"\n    match(gzip_compress(msg.as_slice(), 1)):\n        case Result.Ok(_):\n            output(5)\n        case Result.Err(_):\n            output(0)\n    return 0\n",
    )
    .unwrap();

    let t1 = compile_with_env(&src, &bin, OptLevel::ReleaseO2, SanitizeFlags::default(), &cache, false, Some(&stdlib_copy));
    assert!(t1.counters.native_cache_misses >= 1);

    // Touch header contents (append a comment) -> native cache MUST miss.
    let hdr = stdlib_copy.join("native/artha_sys.h");
    let mut text = std::fs::read_to_string(&hdr).unwrap();
    text.push_str("\n/* cache invalidation probe */\n");
    std::fs::write(&hdr, text).unwrap();

    let t2 = compile_with_env(&src, &bin, OptLevel::ReleaseO2, SanitizeFlags::default(), &cache, false, Some(&stdlib_copy));
    assert!(t2.counters.native_cache_misses >= 1, "expected native cache miss after artha_sys.h change");
    assert_eq!(run_stdout(&bin), "5");

    let _ = std::fs::remove_dir_all(&dir);
}
