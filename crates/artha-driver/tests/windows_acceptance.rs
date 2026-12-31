//! Acceptance checks for the portable minimal subset in `tests/windows/`.
//!
//! Runs natively on Linux AND Windows CI (`windows-latest`). On Linux, verifies
//! semantic parity with the C reference implementation; on Windows, exercises
//! the full native Win64 COFF/PE compilation and execution pipeline.

use artha_driver::timings::Timings;
use artha_driver::{compile_file_with_target, CompileOptions, HostSpec, OptLevel, SanitizeFlags};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/windows")
        .join(name)
}

fn temp_out(label: &str, ext: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "artha win accept {} {}",
        std::process::id(),
        n
    ));
    std::fs::create_dir_all(&dir).unwrap();
    if ext.is_empty() {
        dir.join(label)
    } else {
        dir.join(format!("{label}.{ext}"))
    }
}

fn opts(input: PathBuf, output: PathBuf, opt: OptLevel, emit_obj: bool) -> CompileOptions {
    CompileOptions {
        input,
        output,
        opt,
        target_cpu: String::new(),
        verify_ir: true,
        emit_air: false,
        emit_llvm: false,
        emit_obj,
        timings: false,
        timings_json: false,
        verbose_errors: true,
    }
}

#[test]
fn windows_core_acceptance_programs_match_expected_in_dev_and_o3() {
    let host = HostSpec::detect().unwrap();
    let target = host.default_target().unwrap();
    let exe_ext = target.artifacts().exe_ext;

    for opt in [OptLevel::Dev, OptLevel::ReleaseO3] {
        // Hello World (also exercises paths with spaces!)
        let hello_out = temp_out("hello", exe_ext);
        let mut t = Timings::start();
        compile_file_with_target(
            &opts(fixture("hello_win.artha"), hello_out.clone(), opt, false),
            None,
            SanitizeFlags::default(),
            &mut t,
        )
        .expect("hello_win failed to compile");
        let run = Command::new(&hello_out).output().unwrap();
        let _ = std::fs::remove_dir_all(hello_out.parent().unwrap());
        assert!(run.status.success());
        assert_eq!(String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"), "Hello, Windows!\n");

        // Full core acceptance suite
        let core_out = temp_out("core", exe_ext);
        let mut t2 = Timings::start();
        compile_file_with_target(
            &opts(fixture("win_core_acceptance.artha"), core_out.clone(), opt, false),
            None,
            SanitizeFlags::default(),
            &mut t2,
        )
        .expect("win_core_acceptance failed to compile");
        let run2 = Command::new(&core_out).output().unwrap();
        let _ = std::fs::remove_dir_all(core_out.parent().unwrap());
        assert!(run2.status.success());
        assert_eq!(
            String::from_utf8_lossy(&run2.stdout).replace("\r\n", "\n"),
            "118 9 55 76 298 8 100 408 150\n"
        );

        // Exit code 0 and nonzero exit code 42
        let ok_out = temp_out("exit_ok", exe_ext);
        let mut t3 = Timings::start();
        compile_file_with_target(
            &opts(fixture("win_exit_ok.artha"), ok_out.clone(), opt, false),
            None,
            SanitizeFlags::default(),
            &mut t3,
        )
        .unwrap();
        let st_ok = Command::new(&ok_out).status().unwrap();
        let _ = std::fs::remove_dir_all(ok_out.parent().unwrap());
        assert_eq!(st_ok.code(), Some(0));

        let nz_out = temp_out("exit_nz", exe_ext);
        let mut t4 = Timings::start();
        compile_file_with_target(
            &opts(fixture("win_exit_nonzero.artha"), nz_out.clone(), opt, false),
            None,
            SanitizeFlags::default(),
            &mut t4,
        )
        .unwrap();
        let st_nz = Command::new(&nz_out).status().unwrap();
        let _ = std::fs::remove_dir_all(nz_out.parent().unwrap());
        assert_eq!(st_nz.code(), Some(42));
    }
}

#[test]
#[cfg(windows)]
fn windows_rejects_unimplemented_stdlib_and_c_aggregates() {
    let sys_out = temp_out("reject_sys", "exe");
    let mut t = Timings::start();
    let err = compile_file_with_target(
        &opts(fixture("reject_sys.artha"), sys_out.clone(), OptLevel::Dev, false),
        None,
        SanitizeFlags::default(),
        &mut t,
    )
    .unwrap_err();
    let _ = std::fs::remove_dir_all(sys_out.parent().unwrap());
    assert!(err.contains("artha_sys_windows.c") || err.contains("pthread"), "{err}");

    for fx in ["reject_process.artha", "reject_thread.artha"] {
        let out = temp_out(fx, "exe");
        let mut tp = Timings::start();
        let e = compile_file_with_target(
            &opts(fixture(fx), out.clone(), OptLevel::Dev, false),
            None,
            SanitizeFlags::default(),
            &mut tp,
        )
        .unwrap_err();
        let _ = std::fs::remove_dir_all(out.parent().unwrap());
        assert!(e.contains("artha_sys_windows.c") || e.contains("pthread"), "{fx}: {e}");
    }

    let agg_out = temp_out("reject_agg", "obj");
    let mut t2 = Timings::start();
    let err2 = compile_file_with_target(
        &opts(fixture("reject_c_aggregate.artha"), agg_out.clone(), OptLevel::Dev, true),
        None,
        SanitizeFlags::default(),
        &mut t2,
    )
    .unwrap_err();
    let _ = std::fs::remove_dir_all(agg_out.parent().unwrap());
    assert!(err2.contains("#[repr(C)]"), "{err2}");

    let zst_out = temp_out("reject_zst", "obj");
    let mut t3 = Timings::start();
    let err3 = compile_file_with_target(
        &opts(fixture("reject_c_zst.artha"), zst_out.clone(), OptLevel::Dev, true),
        None,
        SanitizeFlags::default(),
        &mut t3,
    )
    .unwrap_err();
    let _ = std::fs::remove_dir_all(zst_out.parent().unwrap());
    assert!(err3.contains("zero-sized"), "{err3}");
}
