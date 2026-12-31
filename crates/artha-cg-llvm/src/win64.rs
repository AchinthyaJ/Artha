//! Microsoft x64 (Win64) C ABI classification (`x86_64-pc-windows-msvc`).
//!
//! Deliberately isolated from [`crate::sysv`]: **never** reuses System V AMD64
//! eightbyte classification for Windows targets.
//!
//! Verified against official Microsoft Learn x64 Calling Convention docs and
//! `clang 23.1.5 -target x86_64-pc-windows-msvc -S -emit-llvm`:
//! - Positional slots 0..3: `rcx`/`rdx`/`r8`/`r9` for integers/pointers,
//!   `xmm0`-`xmm3` for `f32`/`f64`. Slot 4+ spill to stack after 32-byte shadow
//!   space. LLVM handles register assignment, shadow space, and 16-byte stack
//!   alignment natively for the `x86_64-pc-windows-msvc` target triple.
//! - Aggregates (`#[repr(C)]` structs, fixed arrays inside structs):
//!   - Size `0`: rejected on `extern "C"` (invalid in C/MSVC); `Ignore` internally.
//!   - Size in `{1, 2, 4, 8}` bytes: passed AND returned as an integer of that
//!     exact bit width (`i8`/`i16`/`i32`/`i64`) in a GPR (`rcx`..`r9` / `rax`),
//!     even if all fields are `f32`/`f64` (e.g. `Vec2f { f32, f32 }` -> `i64`).
//!   - Size NOT in `{0, 1, 2, 4, 8}` bytes (e.g. 3, 5, 6, 7, 9..16, 24 bytes):
//!     - Parameter: `PassAbi::IndirectPtr` (plain `ptr align A` to a **caller-owned**
//!       copy, NO `byval` attribute — callee mutations cannot affect caller!).
//!     - Return: `PassAbi::IndirectSret` (hidden `ptr sret(%T) align A` in `rcx`;
//!       LLVM automatically returns that pointer in `rax`).
//! - Windows LLP64 note: Artha uses explicit fixed-width integers (`i32`, `i64`)
//!   and pointer-width `isize`/`usize` (64-bit on `x86_64`), matching MSVC
//!   `int32_t`, `int64_t`, `ptrdiff_t`, and `size_t` with no ambiguous `c_long`.
//! - Unstable / non-C types (`#[repr(artha)]` structs, payload enums, `Slice`,
//!   `GrowArray`) are explicitly rejected on `extern "C"` boundaries on Win64.
//!   Internal Artha-to-Artha calls use the same indirect-copy rules cleanly.

use crate::sysv::{DirectKind, Eightbyte, FnAbi, PassAbi, RegClass};
use artha_ir::CodegenError;
use artha_sema::layout::LayoutCache;
use artha_sema::{EnumDef, StructDef, TypeId, TypeInterner, TypeKind};
use artha_syntax::ast::ReprKind;

/// Validates that a type passed across a Win64 `extern "C"` boundary has a
/// stable, non-zero-sized C layout (`#[repr(C)]` recursively).
fn validate_extern_c_type(
    fn_name: &str,
    ty: TypeId,
    types: &TypeInterner,
    structs: &[StructDef],
    enums: &[EnumDef],
    layouts: &mut LayoutCache,
    is_return: bool,
) -> Result<(), CodegenError> {
    match types.kind(ty).clone() {
        TypeKind::Unit | TypeKind::Never if is_return => Ok(()),
        TypeKind::Unit | TypeKind::Never => Err(CodegenError::new(format!(
            "extern \"C\" function '{fn_name}' uses zero-sized unit parameter on x86_64-pc-windows-msvc"
        ))),
        TypeKind::Bool
        | TypeKind::Char
        | TypeKind::I8
        | TypeKind::I16
        | TypeKind::I32
        | TypeKind::I64
        | TypeKind::ISize
        | TypeKind::U8
        | TypeKind::U16
        | TypeKind::U32
        | TypeKind::U64
        | TypeKind::USize
        | TypeKind::F32
        | TypeKind::F64
        | TypeKind::RawPtr { .. }
        | TypeKind::Error => Ok(()),
        TypeKind::Struct(sid) => {
            let def = &structs[sid.0 as usize];
            if def.repr != ReprKind::C {
                return Err(CodegenError::new(format!(
                    "extern \"C\" function '{fn_name}' uses non-#[repr(C)] struct '{}' \
                     on x86_64-pc-windows-msvc (add #[repr(C)] for stable C layout)",
                    def.name_str
                )));
            }
            let lay = layouts.layout_of_all(ty, types, structs, enums);
            if lay.size == 0 {
                return Err(CodegenError::new(format!(
                    "extern \"C\" function '{fn_name}' uses zero-sized struct '{}' \
                     on x86_64-pc-windows-msvc (zero-sized structs are not valid in MSVC C ABI)",
                    def.name_str
                )));
            }
            for f in &def.fields {
                validate_extern_c_type(fn_name, f.ty, types, structs, enums, layouts, false)?;
            }
            Ok(())
        }
        TypeKind::Enum(eid) => {
            let lay = layouts.layout_of_all(ty, types, structs, enums);
            if lay.enum_payload_size > 0 {
                return Err(CodegenError::new(format!(
                    "extern \"C\" function '{fn_name}' uses tagged payload enum '{}' \
                     on x86_64-pc-windows-msvc (no stable C ABI representation)",
                    enums[eid.0 as usize].name_str
                )));
            }
            if lay.size == 0 {
                return Err(CodegenError::new(format!(
                    "extern \"C\" function '{fn_name}' uses zero-sized enum '{}' \
                     on x86_64-pc-windows-msvc",
                    enums[eid.0 as usize].name_str
                )));
            }
            Ok(())
        }
        TypeKind::Array { elem, len } => {
            let el = layouts.layout_of_all(elem, types, structs, enums);
            if len == 0 || el.size == 0 {
                return Err(CodegenError::new(format!(
                    "extern \"C\" function '{fn_name}' uses zero-sized array '{}' \
                     on x86_64-pc-windows-msvc",
                    types.display(ty)
                )));
            }
            validate_extern_c_type(fn_name, elem, types, structs, enums, layouts, false)
        }
        TypeKind::Slice { .. } | TypeKind::GrowArray { .. } => Err(CodegenError::new(format!(
            "extern \"C\" function '{fn_name}' uses Artha view/collection '{}' by value \
             on x86_64-pc-windows-msvc (wrap in #[repr(C)] struct for C interop)",
            types.display(ty)
        ))),
    }
}

fn classify_aggregate_by_size(size: u64, is_return: bool) -> PassAbi {
    match size {
        0 => PassAbi::Ignore,
        1 | 2 | 4 | 8 => PassAbi::Direct(DirectKind::One(Eightbyte {
            class: RegClass::Integer,
            size: size as u8,
            has_f64: false,
            f32_count: 0,
        })),
        _ if is_return => PassAbi::IndirectSret,
        _ => PassAbi::IndirectPtr,
    }
}

fn classify_value(
    ty: TypeId,
    is_return: bool,
    types: &TypeInterner,
    structs: &[StructDef],
    enums: &[EnumDef],
    layouts: &mut LayoutCache,
) -> PassAbi {
    match types.kind(ty) {
        TypeKind::Unit | TypeKind::Never => PassAbi::Ignore,
        TypeKind::Enum(_) => {
            let lay = layouts.layout_of_all(ty, types, structs, enums);
            if lay.size == 0 {
                PassAbi::Ignore
            } else if lay.enum_payload_size == 0 {
                PassAbi::Direct(DirectKind::Scalar)
            } else {
                classify_aggregate_by_size(lay.size, is_return)
            }
        }
        TypeKind::Struct(_)
        | TypeKind::Array { .. }
        | TypeKind::Slice { .. }
        | TypeKind::GrowArray { .. } => {
            let lay = layouts.layout_of_all(ty, types, structs, enums);
            classify_aggregate_by_size(lay.size, is_return)
        }
        _ => PassAbi::Direct(DirectKind::Scalar),
    }
}

/// Classifies a function signature under the Microsoft x64 ABI.
///
/// Applies identical Win64 aggregate rules to `extern "C"`, `#[no_mangle]`, and
/// internal functions so Artha->C, C->Artha, and callbacks (`fn_addr`) all agree
/// seamlessly without ever touching System V AMD64 classification.
pub fn classify_fn(
    fn_name: &str,
    is_extern_c: bool,
    param_tys: &[(TypeId, bool /* is_inout */)],
    ret_ty: TypeId,
    types: &TypeInterner,
    structs: &[StructDef],
    enums: &[EnumDef],
    layouts: &mut LayoutCache,
) -> Result<FnAbi, CodegenError> {
    if is_extern_c {
        for &(ty, is_inout) in param_tys {
            if !is_inout {
                validate_extern_c_type(fn_name, ty, types, structs, enums, layouts, false)?;
            }
        }
        validate_extern_c_type(fn_name, ret_ty, types, structs, enums, layouts, true)?;
    }

    let ret = classify_value(ret_ty, true, types, structs, enums, layouts);
    let mut args = Vec::with_capacity(param_tys.len());
    for &(ty, is_inout) in param_tys {
        if is_inout {
            args.push(PassAbi::Direct(DirectKind::Scalar));
        } else {
            args.push(classify_value(ty, false, types, structs, enums, layouts));
        }
    }
    Ok(FnAbi { ret, args })
}

#[cfg(test)]
mod tests {
    use super::*;
    use artha_sema::{FieldDef, StructId};
    use artha_syntax::{FileId, Span, Symbol};

    fn mk_struct(
        id: u32,
        name: &str,
        repr: ReprKind,
        types: &mut TypeInterner,
        fields: Vec<(&str, TypeId)>,
    ) -> StructDef {
        let sid = StructId(id);
        let ty_id = types.intern(TypeKind::Struct(sid));
        StructDef {
            id: sid,
            is_pub: true,
            file: FileId(0),
            name: Symbol(id),
            name_str: name.to_owned(),
            repr,
            unsafe_send: false,
            fields: fields
                .into_iter()
                .enumerate()
                .map(|(i, (n, t))| FieldDef {
                    is_pub: true,
                    name: Symbol(100 + i as u32),
                    name_str: n.to_owned(),
                    ty: t,
                    default: None,
                    span: Span::default(),
                })
                .collect(),
            ty_id,
            drop_fn: None,
            span: Span::default(),
        }
    }

    #[test]
    fn win64_matches_msvc_size_classification() {
        let mut types = TypeInterner::new();
        let mut layouts = LayoutCache::with_pointer_width(8);

        let s1 = mk_struct(0, "S1", ReprKind::C, &mut types, vec![("a", TypeInterner::U8)]);
        let s3 = mk_struct(1, "S3", ReprKind::C, &mut types, vec![("a", TypeInterner::U8), ("b", TypeInterner::U8), ("c", TypeInterner::U8)]);
        let f4 = mk_struct(2, "F4", ReprKind::C, &mut types, vec![("x", TypeInterner::F32)]);
        let vec2f = mk_struct(3, "Vec2f", ReprKind::C, &mut types, vec![("x", TypeInterner::F32), ("y", TypeInterner::F32)]);
        let big16 = mk_struct(4, "Pair16", ReprKind::C, &mut types, vec![("a", TypeInterner::I64), ("b", TypeInterner::F64)]);
        let empty = mk_struct(5, "Empty", ReprKind::C, &mut types, vec![]);
        let artha_repr = mk_struct(6, "ArthaS", ReprKind::Artha, &mut types, vec![("a", TypeInterner::U8), ("b", TypeInterner::I64)]);
        let structs = vec![s1.clone(), s3.clone(), f4.clone(), vec2f.clone(), big16.clone(), empty.clone(), artha_repr.clone()];

        // 1-byte -> Integer(1)
        let a1 = classify_fn("f1", true, &[(s1.ty_id, false)], s1.ty_id, &types, &structs, &[], &mut layouts).unwrap();
        assert_eq!(a1.ret, PassAbi::Direct(DirectKind::One(Eightbyte { class: RegClass::Integer, size: 1, has_f64: false, f32_count: 0 })));
        assert_eq!(a1.args, vec![a1.ret.clone()]);

        // 3-byte -> IndirectPtr param / IndirectSret return (NOT packed into integer!)
        let a3 = classify_fn("f3", true, &[(s3.ty_id, false)], s3.ty_id, &types, &structs, &[], &mut layouts).unwrap();
        assert_eq!(a3.ret, PassAbi::IndirectSret);
        assert_eq!(a3.args, vec![PassAbi::IndirectPtr]);

        // 4-byte float struct -> Integer(4) in GPR, NOT SSE!
        let af4 = classify_fn("ff4", true, &[(f4.ty_id, false)], f4.ty_id, &types, &structs, &[], &mut layouts).unwrap();
        assert_eq!(af4.ret, PassAbi::Direct(DirectKind::One(Eightbyte { class: RegClass::Integer, size: 4, has_f64: false, f32_count: 0 })));

        // 8-byte Vec2f -> Integer(8) in GPR, NOT <2 x float>!
        let av2 = classify_fn("fv2", true, &[(vec2f.ty_id, false)], vec2f.ty_id, &types, &structs, &[], &mut layouts).unwrap();
        assert_eq!(av2.ret, PassAbi::Direct(DirectKind::One(Eightbyte { class: RegClass::Integer, size: 8, has_f64: false, f32_count: 0 })));

        // 16-byte struct -> IndirectPtr param / IndirectSret return!
        let a16 = classify_fn("f16", true, &[(big16.ty_id, false)], big16.ty_id, &types, &structs, &[], &mut layouts).unwrap();
        assert_eq!(a16.ret, PassAbi::IndirectSret);
        assert_eq!(a16.args, vec![PassAbi::IndirectPtr]);

        // Reject zero-sized and non-#[repr(C)] structs on extern "C".
        let e_zst = classify_fn("fz", true, &[(empty.ty_id, false)], TypeInterner::UNIT, &types, &structs, &[], &mut layouts).unwrap_err();
        assert!(e_zst.message.contains("zero-sized"), "{}", e_zst.message);

        let e_repr = classify_fn("fr", true, &[(artha_repr.ty_id, false)], TypeInterner::UNIT, &types, &structs, &[], &mut layouts).unwrap_err();
        assert!(e_repr.message.contains("#[repr(C)]"), "{}", e_repr.message);

        // Internal calls still accept zero-sized and #[repr(artha)] structs cleanly.
        assert!(classify_fn("iz", false, &[(empty.ty_id, false)], empty.ty_id, &types, &structs, &[], &mut layouts).is_ok());
        assert!(classify_fn("ir", false, &[(artha_repr.ty_id, false)], artha_repr.ty_id, &types, &structs, &[], &mut layouts).is_ok());
    }
}
