use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use artha_sema::layout::LayoutCache;
use artha_sema::{FieldDef, StructDef, StructId, TypeInterner, TypeKind};
use artha_syntax::ast::ReprKind;
use artha_syntax::{Span, Symbol};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[test]
fn bidirectional_sysv_amd64_abi_with_clang() {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/abi");
    let artha_src = base.join("abi_artha.artha");
    let c_src = base.join("abi_c.c");
    let obj_path = std::env::temp_dir().join(format!("artha_abi_{}.o", std::process::id()));
    let bin_path = std::env::temp_dir().join(format!("artha_abi_{}.bin", std::process::id()));

    let opts = CompileOptions {
        input: artha_src,
        output: obj_path.clone(),
        opt: OptLevel::ReleaseO2,
        target_cpu: "x86-64".to_owned(),
        target_triple: None,
        verify_ir: true,
        emit_air: false,
        emit_llvm: false,
        emit_obj: true,
        timings: false,
        timings_json: false,
        verbose_errors: true,
    };
    let mut t = Timings::start();
    compile_file(&opts, &mut t).expect("failed to compile abi_artha.artha");

    let mut linked = false;
    let mut last_err = String::new();
    for flag in ["-fuse-ld=mold", "-fuse-ld=lld", ""] {
        let mut cmd = Command::new("clang");
        cmd.arg("-O2");
        if !flag.is_empty() {
            cmd.arg(flag);
        }
        let link = cmd
            .arg(&c_src)
            .arg(&obj_path)
            .arg("-o")
            .arg(&bin_path)
            .output()
            .expect("failed to invoke clang");
        if link.status.success() {
            linked = true;
            break;
        }
        last_err = String::from_utf8_lossy(&link.stderr).into_owned();
    }
    assert!(linked, "clang link failed: {last_err}");

    let run = Command::new(&bin_path).output().unwrap();
    let _ = fs::remove_file(&obj_path);
    let _ = fs::remove_file(&bin_path);
    assert!(
        run.status.success(),
        "ABI suite failed (code {:?}): stderr={}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), "sysv abi bidirectional ok\n");
}

#[test]
fn repr_artha_reorders_fields_and_rejects_recursive_structs() {
    // { u8, i64, u8 }: repr(C) = 24 bytes, repr(artha) = 16 bytes!
    let mut types = TypeInterner::new();
    let mut layouts = LayoutCache::new();
    let make = |id: u32, repr: ReprKind, ti: &mut TypeInterner| {
        let sid = StructId(id);
        let ty_id = ti.intern(TypeKind::Struct(sid));
        StructDef {
            id: sid,
            is_pub: true,
            file: artha_syntax::FileId(0),
            name: Symbol(id),
            name_str: "S".into(),
            repr,
            fields: vec![
                FieldDef { is_pub: true, name: Symbol(10), name_str: "a".into(), ty: TypeInterner::U8, default: None, span: Span::default() },
                FieldDef { is_pub: true, name: Symbol(11), name_str: "b".into(), ty: TypeInterner::I64, default: None, span: Span::default() },
                FieldDef { is_pub: true, name: Symbol(12), name_str: "c".into(), ty: TypeInterner::U8, default: None, span: Span::default() },
            ],
            ty_id,
            drop_fn: None,
            span: Span::default(),
        }
    };
    let c_s = make(0, ReprKind::C, &mut types);
    let a_s = make(1, ReprKind::Artha, &mut types);
    let structs = vec![c_s.clone(), a_s.clone()];
    assert_eq!(layouts.layout_of(c_s.ty_id, &types, &structs).size, 24);
    assert_eq!(layouts.layout_of(a_s.ty_id, &types, &structs).size, 16);

    // Recursive struct rejected with E0072
    let bad = std::env::temp_dir().join(format!("artha_cycle_{}.artha", std::process::id()));
    let out = std::env::temp_dir().join(format!("artha_cycle_{}.o", std::process::id()));
    fs::write(&bad, "struct Node:\n    Node next\nfn int main():\n    return 0\n").unwrap();
    let mut t = Timings::start();
    let err = compile_file(
        &CompileOptions {
            input: bad.clone(),
            output: out.clone(),
            opt: OptLevel::Dev,
            target_cpu: "x86-64".into(),
            target_triple: None,
            verify_ir: true,
            emit_air: false,
            emit_llvm: false,
            emit_obj: true,
            timings: false,
            timings_json: false,
            verbose_errors: true,
        },
        &mut t,
    )
    .unwrap_err();
    let _ = fs::remove_file(&bad);
    let _ = fs::remove_file(&out);
    assert!(err.contains("E0072"), "expected E0072, got: {err}");
}
