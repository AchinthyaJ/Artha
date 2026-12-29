use artha_driver::timings::Timings;
use artha_driver::{compile_file, compile_file_with_sanitize, CompileOptions, OptLevel, SanitizeFlags};
use std::fs;
use std::path::PathBuf;

fn compile_obj(name: &str, src: &str, triple: Option<&str>) -> Result<Vec<u8>, String> {
    let dir = std::env::temp_dir().join(format!("artha_target_{}_{}", std::process::id(), name));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.artha");
    let output = dir.join("out.o");
    fs::write(&input, src).unwrap();
    let opts = CompileOptions {
        input,
        output: output.clone(),
        opt: OptLevel::Dev,
        target_cpu: "x86-64".to_owned(),
        target_triple: triple.map(str::to_owned),
        verify_ir: true,
        emit_air: false,
        emit_llvm: false,
        emit_obj: true,
        timings: false,
        timings_json: false,
        verbose_errors: true,
    };
    let mut t = Timings::start();
    compile_file(&opts, &mut t)?;
    let bytes = fs::read(&output).unwrap();
    let _ = fs::remove_dir_all(&dir);
    Ok(bytes)
}

const MAIN_ONLY: &str = "fn int main():\n    return 0\n";

#[test]
fn each_supported_triple_emits_the_correct_object_format() {
    // ELF64 for the Linux host.
    let elf = compile_obj("elf", MAIN_ONLY, None).unwrap();
    assert_eq!(&elf[0..4], &[0x7f, b'E', b'L', b'F']);

    // COFF (PE32+ machine AMD64 = 0x8664, little-endian) for Windows.
    let coff = compile_obj("coff", MAIN_ONLY, Some("x86_64-pc-windows-msvc")).unwrap();
    assert_eq!(&coff[0..2], &[0x64, 0x86], "expected COFF AMD64 machine field");

    // Mach-O 64-bit (MH_MAGIC_64 = 0xFEEDFACF, little-endian) with cputype for ARM64 (0x0100000C)
    // and x86-64 (0x01000007).
    let macho_arm = compile_obj("macho_arm", MAIN_ONLY, Some("aarch64-apple-darwin")).unwrap();
    assert_eq!(&macho_arm[0..4], &[0xCF, 0xFA, 0xED, 0xFE]);
    assert_eq!(&macho_arm[4..8], &[0x0C, 0x00, 0x00, 0x01], "expected Mach-O ARM64 cputype");

    let macho_x86 = compile_obj("macho_x86", MAIN_ONLY, Some("x86_64-apple-darwin")).unwrap();
    assert_eq!(&macho_x86[0..4], &[0xCF, 0xFA, 0xED, 0xFE]);
    assert_eq!(&macho_x86[4..8], &[0x07, 0x00, 0x00, 0x01], "expected Mach-O x86-64 cputype");
}

#[test]
fn unknown_triples_are_rejected_explicitly() {
    let err = compile_obj("unknown", MAIN_ONLY, Some("riscv64gc-unknown-linux-gnu")).unwrap_err();
    assert!(err.contains("unsupported target triple"), "{err}");
    // Near-miss of a supported triple must not be accepted by prefix or substring.
    let err2 = compile_obj("nearmiss", MAIN_ONLY, Some("x86_64-unknown-linux-gnu-evil")).unwrap_err();
    assert!(err2.contains("unsupported target triple"), "{err2}");
}

#[test]
fn linking_non_host_executables_is_an_explicit_error() {
    let dir = std::env::temp_dir().join(format!("artha_target_link_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.artha");
    fs::write(&input, MAIN_ONLY).unwrap();
    let opts = CompileOptions {
        input,
        output: PathBuf::from(dir.join("app.exe")),
        opt: OptLevel::Dev,
        target_cpu: "x86-64".to_owned(),
        target_triple: Some("x86_64-pc-windows-msvc".to_owned()),
        verify_ir: true,
        emit_air: false,
        emit_llvm: false,
        emit_obj: false,
        timings: false,
        timings_json: false,
        verbose_errors: true,
    };
    let mut t = Timings::start();
    let err = compile_file(&opts, &mut t).unwrap_err();
    let _ = fs::remove_dir_all(&dir);
    assert!(err.contains("use --emit-obj"), "{err}");
    assert!(!dir.join("app.exe").exists());
}

#[test]
fn sanitizers_are_rejected_on_non_linux_targets() {
    let dir = std::env::temp_dir().join(format!("artha_target_san_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.artha");
    fs::write(&input, MAIN_ONLY).unwrap();
    let opts = CompileOptions {
        input,
        output: dir.join("out.o"),
        opt: OptLevel::Dev,
        target_cpu: "x86-64".to_owned(),
        target_triple: Some("x86_64-pc-windows-msvc".to_owned()),
        verify_ir: true,
        emit_air: false,
        emit_llvm: false,
        emit_obj: true,
        timings: false,
        timings_json: false,
        verbose_errors: true,
    };
    let mut t = Timings::start();
    let sanitize = SanitizeFlags { address: true, undefined: false, thread: false };
    let err = compile_file_with_sanitize(&opts, sanitize, &mut t).unwrap_err();
    let _ = fs::remove_dir_all(&dir);
    assert!(err.contains("--sanitize is only supported"), "{err}");
}

#[test]
fn extern_c_aggregates_are_rejected_off_sysv_but_scalars_are_allowed() {
    let agg = "struct P:\n    i32 x\n    i32 y\n\nextern \"C\":\n    fn take(P p)\n\nfn int main():\n    return 0\n";
    let err = compile_obj("agg_win", agg, Some("x86_64-pc-windows-msvc")).unwrap_err();
    assert!(err.contains("aggregate"), "{err}");
    let err2 = compile_obj("agg_mac", agg, Some("aarch64-apple-darwin")).unwrap_err();
    assert!(err2.contains("aggregate"), "{err2}");

    // Scalar extern "C" signatures use the same convention on every supported target.
    let scalar = "extern \"C\":\n    fn i32 abs(i32 v)\n\nfn int main():\n    return 0\n";
    assert!(compile_obj("scalar_win", scalar, Some("x86_64-pc-windows-msvc")).is_ok());
    assert!(compile_obj("scalar_mac", scalar, Some("aarch64-apple-darwin")).is_ok());
}
