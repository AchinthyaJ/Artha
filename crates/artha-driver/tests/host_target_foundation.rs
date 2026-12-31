//! Integration tests for Step 1 of Cross-Platform Foundation:
//! Host vs Target separation, unified TargetSpec validation, ABI refusal,
//! linker/artifact boundaries, cache identity separation, and pointer-width layout.

use artha_cg_llvm::{abi, LlvmBackend};
use artha_driver::timings::Timings;
use artha_driver::{
    cache, compile_file_with_target, platform, CompileOptions, CallingConv, Endianness, HostSpec,
    ObjectFormat, OptLevel, PointerWidth, SanitizeFlags, TargetAbi, TargetArch, TargetOs,
    TargetSpec,
};
use artha_ir::AirModule;
use artha_sema::layout::LayoutCache;
use artha_sema::{TypeInterner, TypeKind};
use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "artha_host_target_{}_{}_{}",
        std::process::id(),
        n,
        label
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn base_opts(input: PathBuf, output: PathBuf, emit_obj: bool) -> CompileOptions {
    CompileOptions {
        input,
        output,
        opt: OptLevel::ReleaseO2,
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
fn explicit_linux_target_matches_default_host_output() {
    let dir = temp_dir("explicit_linux");
    let src = dir.join("app.artha");
    let bin_default = dir.join("app_default");
    let bin_explicit = dir.join("app_explicit");
    std::fs::write(&src, "fn int main():\n    output(40 + 2)\n    return 0\n").unwrap();

    let mut t1 = Timings::start();
    compile_file_with_target(
        &base_opts(src.clone(), bin_default.clone(), false),
        None,
        SanitizeFlags::default(),
        &mut t1,
    )
    .expect("default host compile failed");

    let mut t2 = Timings::start();
    compile_file_with_target(
        &base_opts(src, bin_explicit.clone(), false),
        Some("x86_64-unknown-linux-gnu"),
        SanitizeFlags::default(),
        &mut t2,
    )
    .expect("explicit linux target compile failed");

    let out1 = Command::new(&bin_default).output().unwrap();
    let out2 = Command::new(&bin_explicit).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out1.status.success() && out2.status.success());
    assert_eq!(out1.stdout, b"42\n");
    assert_eq!(out1.stdout, out2.stdout);
}

#[test]
fn unrecognized_and_unimplemented_targets_fail_deterministically() {
    let dir = temp_dir("unsupported");
    let src = dir.join("app.artha");
    std::fs::write(&src, "fn int main():\n    return 0\n").unwrap();

    // Cross-target --emit-obj works between implemented x86-64 targets (Linux <-> Windows),
    // while cross-linking (emit_obj=false) is still rejected cleanly.
    // macOS targets remain unimplemented for both emit_obj=false and emit_obj=true.
    let win_obj = dir.join("cross_win.obj");
    let mut tw = Timings::start();
    compile_file_with_target(
        &base_opts(src.clone(), win_obj.clone(), true),
        Some("x86_64-pc-windows-msvc"),
        SanitizeFlags::default(),
        &mut tw,
    )
    .expect("Linux->Win64 COFF --emit-obj should succeed");
    let win_bytes = std::fs::read(&win_obj).unwrap();
    assert!(win_bytes.len() >= 20 && u16::from_le_bytes([win_bytes[0], win_bytes[1]]) == 0x8664);

    let win_exe = dir.join("cross_win.exe");
    let mut tw2 = Timings::start();
    let win_err = compile_file_with_target(
        &base_opts(src.clone(), win_exe.clone(), false),
        Some("x86_64-pc-windows-msvc"),
        SanitizeFlags::default(),
        &mut tw2,
    )
    .unwrap_err();
    assert!(win_err.contains("cross-compilation") && win_err.contains("x86_64-pc-windows-msvc"), "{win_err}");
    assert!(!win_exe.exists());

    for triple in ["x86_64-apple-darwin", "aarch64-apple-darwin"] {
        for emit_obj in [false, true] {
            let out = dir.join(format!("out_{emit_obj}.bin"));
            let mut t = Timings::start();
            let err = compile_file_with_target(
                &base_opts(src.clone(), out.clone(), emit_obj),
                Some(triple),
                SanitizeFlags::default(),
                &mut t,
            )
            .unwrap_err();
            assert!(
                (err.contains("not yet supported") || err.contains("cross-compilation")) && err.contains(triple),
                "unexpected error for {triple} (emit_obj={emit_obj}): {err}"
            );
            assert!(!out.exists(), "must not emit artifact for rejected target {triple}");
        }
    }

    // Unknown and near-miss triples must fail deterministically.
    for bad in [
        "",
        "x86_64-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "wasm32-unknown-unknown",
        "invalid",
    ] {
        let out = dir.join("bad.o");
        let mut t = Timings::start();
        let err = compile_file_with_target(
            &base_opts(src.clone(), out.clone(), true),
            Some(bad),
            SanitizeFlags::default(),
            &mut t,
        )
        .unwrap_err();
        assert!(
            err.contains("unknown target triple"),
            "unexpected error for '{bad}': {err}"
        );
        assert!(!out.exists());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn backend_and_linker_refuse_unsupported_targets_directly() {
    let host = HostSpec::detect().unwrap();
    let backend = LlvmBackend::new();
    let types = TypeInterner::new();
    let air = AirModule {
        name: "empty".to_owned(),
        fns: Vec::new(),
        entry_fn: None,
    };
    let dir = temp_dir("direct_refusal");
    let out = dir.join("out.exe");

    for triple in ["x86_64-apple-darwin", "aarch64-apple-darwin"] {
        let target = TargetSpec::from_triple(triple).unwrap();
        assert!(!target.is_supported());
        assert!(abi::validate_target_for_codegen(&target, SanitizeFlags::default()).is_err());

        let mut hits = 0;
        let mut misses = 0;
        let cg_err = backend
            .compile_unit_cgus_cached(
                &air,
                &types,
                &[],
                &[],
                &target,
                OptLevel::Dev,
                1,
                true,
                false,
                SanitizeFlags::default(),
                |_, _| None,
                |_, _, _| {},
                &mut hits,
                &mut misses,
            )
            .unwrap_err();
        assert!(cg_err.message.contains("not yet supported"), "{}", cg_err.message);
        assert_eq!(hits, 0);
        assert_eq!(misses, 0);

        let link_err = platform::link_executable(&platform::LinkRequest {
            objs: &[],
            out: &out,
            host: &host,
            target: &target,
            sanitize: SanitizeFlags::default(),
            link_libs: &[],
            stdlib_roots: &[],
        })
        .unwrap_err();
        assert!(link_err.contains("not supported"), "{link_err}");
    }

    // Windows linking from a Linux host must be refused (no cross-linking in Step 2).
    let win = TargetSpec::from_triple("x86_64-pc-windows-msvc").unwrap();
    let win_link_err = platform::link_executable(&platform::LinkRequest {
        objs: &[],
        out: &out,
        host: &host,
        target: &win,
        sanitize: SanitizeFlags::default(),
        link_libs: &[],
        stdlib_roots: &[],
    })
    .unwrap_err();
    assert!(win_link_err.contains("cross-linking"), "{win_link_err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cgu_cache_keys_separate_incompatible_targets() {
    let types = TypeInterner::new();
    let air = AirModule {
        name: "mod".to_owned(),
        fns: Vec::new(),
        entry_fn: None,
    };
    let empty_cross = HashSet::new();
    let range = 0..0;
    let san = SanitizeFlags::default();

    let linux = TargetSpec::linux_x86_64();
    let linux_v3 = linux.clone().with_cpu("x86-64-v3");
    let linux_dl = linux.clone().with_data_layout("e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-f80:128-n8:16:32:64-S128");
    let win = TargetSpec::from_triple("x86_64-pc-windows-msvc").unwrap();
    let mac_x64 = TargetSpec::from_triple("x86_64-apple-darwin").unwrap();
    let mac_arm = TargetSpec::from_triple("aarch64-apple-darwin").unwrap();

    // Even if triple strings are tampered with, ABI/object format/pointer width/endianness must separate keys.
    let mut linux_fake_coff = linux.clone();
    linux_fake_coff.object_format = ObjectFormat::Coff;
    let mut linux_fake_win_cc = linux.clone();
    linux_fake_win_cc.calling_conv = CallingConv::Win64;
    let mut linux_fake_32 = linux.clone();
    linux_fake_32.pointer_width = PointerWidth::W32;
    let mut linux_fake_be = linux.clone();
    linux_fake_be.endianness = Endianness::Big;
    let mut linux_fake_arch = linux.clone();
    linux_fake_arch.arch = TargetArch::AArch64;
    let mut linux_fake_os = linux.clone();
    linux_fake_os.os = TargetOs::Windows;
    let mut linux_fake_abi = linux.clone();
    linux_fake_abi.abi = TargetAbi::Msvc;

    let specs = [
        ("linux", linux),
        ("linux_v3", linux_v3),
        ("linux_dl", linux_dl),
        ("win", win),
        ("mac_x64", mac_x64),
        ("mac_arm", mac_arm),
        ("fake_coff", linux_fake_coff),
        ("fake_win_cc", linux_fake_win_cc),
        ("fake_32", linux_fake_32),
        ("fake_be", linux_fake_be),
        ("fake_arch", linux_fake_arch),
        ("fake_os", linux_fake_os),
        ("fake_abi", linux_fake_abi),
    ];

    let keys: Vec<_> = specs
        .iter()
        .map(|(name, spec)| {
            (
                *name,
                cache::cgu_cache_key(&air, &types, &[], &[], spec, OptLevel::ReleaseO2, san, &range, &empty_cross),
            )
        })
        .collect();

    for i in 0..keys.len() {
        for j in (i + 1)..keys.len() {
            assert_ne!(
                keys[i].1, keys[j].1,
                "CGU cache key collision between '{}' and '{}'",
                keys[i].0, keys[j].0
            );
        }
    }
}

#[test]
fn cache_object_validation_uses_target_format() {
    let dir = temp_dir("obj_validation");
    let linux = TargetSpec::linux_x86_64();
    let win = TargetSpec::from_triple("x86_64-pc-windows-msvc").unwrap();

    // Valid ELF64 x86-64 header passes for Linux, fails and is removed for Windows COFF.
    let mut elf = vec![0u8; 64];
    elf[0..4].copy_from_slice(b"\x7fELF");
    elf[4] = 2;
    elf[18..20].copy_from_slice(&0x003eu16.to_le_bytes());
    let p_ok = dir.join("elf_ok.o");
    std::fs::write(&p_ok, &elf).unwrap();
    assert!(cache::load_valid_obj(&p_ok, &linux).is_some());

    let p_wrong = dir.join("elf_wrong_target.obj");
    std::fs::write(&p_wrong, &elf).unwrap();
    assert!(cache::load_valid_obj(&p_wrong, &win).is_none());
    assert!(!p_wrong.exists(), "mismatched cached object should be evicted");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn platform_artifact_and_shim_conventions() {
    let dir = temp_dir("shim_resolve");
    let native = dir.join("native");
    std::fs::create_dir_all(&native).unwrap();
    std::fs::write(native.join("portable.c"), "").unwrap();
    std::fs::write(native.join("sys_linux.c"), "").unwrap();
    std::fs::write(native.join("sys_windows.c"), "").unwrap();
    std::fs::write(native.join("sys_macos.c"), "").unwrap();

    let linux = TargetSpec::linux_x86_64();
    let win = TargetSpec::from_triple("x86_64-pc-windows-msvc").unwrap();
    let mac = TargetSpec::from_triple("aarch64-apple-darwin").unwrap();

    assert_eq!(
        platform::resolve_native_shim(std::slice::from_ref(&dir), &linux, "portable").unwrap(),
        native.join("portable.c")
    );
    assert_eq!(
        platform::resolve_native_shim(std::slice::from_ref(&dir), &linux, "sys").unwrap(),
        native.join("sys_linux.c")
    );
    assert_eq!(
        platform::resolve_native_shim(std::slice::from_ref(&dir), &win, "sys").unwrap(),
        native.join("sys_windows.c")
    );
    assert_eq!(
        platform::resolve_native_shim(std::slice::from_ref(&dir), &mac, "sys").unwrap(),
        native.join("sys_macos.c")
    );

    assert_eq!(
        platform::default_output_path(&PathBuf::from("app.artha"), &linux, false),
        PathBuf::from("app")
    );
    assert_eq!(
        platform::default_output_path(&PathBuf::from("app.artha"), &linux, true),
        PathBuf::from("app.o")
    );
    assert_eq!(
        platform::default_output_path(&PathBuf::from("app.artha"), &win, false),
        PathBuf::from("app.exe")
    );
    assert_eq!(
        platform::default_output_path(&PathBuf::from("app.artha"), &win, true),
        PathBuf::from("app.obj")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layout_cache_respects_pointer_width() {
    let mut types = TypeInterner::new();
    let raw_ptr = types.intern(TypeKind::RawPtr {
        mutable: false,
        inner: TypeInterner::U8,
    });
    let slice = types.intern(TypeKind::Slice {
        mutable: false,
        elem: TypeInterner::U8,
    });
    let grow = types.intern(TypeKind::GrowArray {
        elem: TypeInterner::I32,
    });

    let mut lay64 = LayoutCache::with_pointer_width(8);
    assert_eq!(lay64.layout_of(TypeInterner::ISIZE, &types, &[]).size, 8);
    assert_eq!(lay64.layout_of(TypeInterner::USIZE, &types, &[]).size, 8);
    assert_eq!(lay64.layout_of(raw_ptr, &types, &[]).size, 8);
    assert_eq!(lay64.layout_of(slice, &types, &[]).size, 16);
    assert_eq!(lay64.layout_of(grow, &types, &[]).size, 24);

    let mut lay32 = LayoutCache::with_pointer_width(4);
    assert_eq!(lay32.layout_of(TypeInterner::ISIZE, &types, &[]).size, 4);
    assert_eq!(lay32.layout_of(TypeInterner::USIZE, &types, &[]).size, 4);
    assert_eq!(lay32.layout_of(raw_ptr, &types, &[]).size, 4);
    assert_eq!(lay32.layout_of(slice, &types, &[]).size, 8);
    assert_eq!(lay32.layout_of(grow, &types, &[]).size, 12);
}
