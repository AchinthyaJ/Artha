//! Minimal Microsoft x64 (Win64) calling convention lowering (Step 2).
//!
//! Deliberately isolated from [`crate::sysv`]: **never** reuses System V AMD64
//! eightbyte classification for Windows targets.
//!
//! Scope (Step 2):
//! - `extern "C"` functions: scalar parameters/returns and `inout` pointers only.
//!   LLVM natively lowers Win64 positional registers (`rcx`/`rdx`/`r8`/`r9`,
//!   `xmm0`-`xmm3`), 32-byte shadow space, stack spill arguments, and 16-byte
//!   stack alignment when targeting `x86_64-pc-windows-msvc`.
//!   Any `extern "C"` signature passing or returning an aggregate by value is
//!   rejected explicitly until Step 3 (comprehensive Win64 C aggregate ABI).
//! - Internal (`extern "artha"`) functions: scalars direct, ZSTs ignored,
//!   `inout` as pointer, and non-ZST aggregates passed indirectly via `byval`/
//!   `sret` pointers (consistent within Artha modules under Win64 LLVM).

use crate::sysv::{DirectKind, FnAbi, PassAbi};
use artha_ir::CodegenError;
use artha_sema::layout::LayoutCache;
use artha_sema::{EnumDef, StructDef, TypeId, TypeInterner, TypeKind};

/// True for scalar types whose Win64 C-ABI passing convention is handled
/// directly by LLVM (`rcx`/`rdx`/`r8`/`r9`, `xmm0`-`xmm3`, `rax`/`xmm0`).
pub fn is_win64_scalar(types: &TypeInterner, ty: TypeId) -> bool {
    matches!(
        types.kind(ty),
        TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Bool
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
            | TypeKind::Error
    )
}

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
            if !is_inout && !is_win64_scalar(types, ty) {
                return Err(CodegenError::new(format!(
                    "extern \"C\" function '{fn_name}' passes aggregate type '{}' by value on \
                     x86_64-pc-windows-msvc; comprehensive Microsoft x64 C aggregate ABI is \
                     deferred to Step 3",
                    types.display(ty)
                )));
            }
        }
        if !is_win64_scalar(types, ret_ty) {
            return Err(CodegenError::new(format!(
                "extern \"C\" function '{fn_name}' returns aggregate type '{}' by value on \
                 x86_64-pc-windows-msvc; comprehensive Microsoft x64 C aggregate ABI is \
                 deferred to Step 3",
                types.display(ret_ty)
            )));
        }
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
            } else if is_return {
                PassAbi::IndirectSret
            } else {
                PassAbi::IndirectByVal
            }
        }
        TypeKind::Struct(_) | TypeKind::Array { .. } | TypeKind::Slice { .. } | TypeKind::GrowArray { .. } => {
            let lay = layouts.layout_of_all(ty, types, structs, enums);
            if lay.size == 0 {
                PassAbi::Ignore
            } else if is_return {
                PassAbi::IndirectSret
            } else {
                PassAbi::IndirectByVal
            }
        }
        _ => PassAbi::Direct(DirectKind::Scalar),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use artha_sema::{FieldDef, StructId};
    use artha_syntax::ast::ReprKind;
    use artha_syntax::{FileId, Span, Symbol};

    fn make_pair_struct(types: &mut TypeInterner) -> StructDef {
        let sid = StructId(0);
        let ty_id = types.intern(TypeKind::Struct(sid));
        StructDef {
            id: sid,
            is_pub: true,
            file: FileId(0),
            name: Symbol(0),
            name_str: "Pair".to_owned(),
            repr: ReprKind::C,
            unsafe_send: false,
            fields: vec![
                FieldDef {
                    is_pub: true,
                    name: Symbol(1),
                    name_str: "a".to_owned(),
                    ty: TypeInterner::I64,
                    default: None,
                    span: Span::default(),
                },
                FieldDef {
                    is_pub: true,
                    name: Symbol(2),
                    name_str: "b".to_owned(),
                    ty: TypeInterner::I64,
                    default: None,
                    span: Span::default(),
                },
            ],
            ty_id,
            drop_fn: None,
            span: Span::default(),
        }
    }

    #[test]
    fn win64_allows_scalars_and_rejects_extern_c_aggregates() {
        let mut types = TypeInterner::new();
        let mut layouts = LayoutCache::with_pointer_width(8);
        let pair = make_pair_struct(&mut types);
        let structs = vec![pair.clone()];

        // Many mixed scalar parameters + float return -> allowed.
        let params = [
            (TypeInterner::I32, false),
            (TypeInterner::F64, false),
            (TypeInterner::BOOL, false),
            (TypeInterner::I64, false),
            (TypeInterner::F32, false),
            (TypeInterner::USIZE, false),
            (TypeInterner::I32, true),
        ];
        let abi = classify_fn(
            "many_args",
            true,
            &params,
            TypeInterner::F64,
            &types,
            &structs,
            &[],
            &mut layouts,
        )
        .expect("scalar extern C should pass on Win64");
        assert_eq!(abi.ret, PassAbi::Direct(DirectKind::Scalar));
        assert!(abi.args.iter().all(|a| *a == PassAbi::Direct(DirectKind::Scalar)));

        // Internal aggregate pass/return -> indirect byval / sret (never SysV eightbyte!).
        let int_abi = classify_fn(
            "internal_pair",
            false,
            &[(pair.ty_id, false)],
            pair.ty_id,
            &types,
            &structs,
            &[],
            &mut layouts,
        )
        .expect("internal aggregate should work");
        assert_eq!(int_abi.ret, PassAbi::IndirectSret);
        assert_eq!(int_abi.args, vec![PassAbi::IndirectByVal]);

        // extern "C" aggregate param/return -> explicit error!
        let err_p = classify_fn(
            "c_take_pair",
            true,
            &[(pair.ty_id, false)],
            TypeInterner::UNIT,
            &types,
            &structs,
            &[],
            &mut layouts,
        )
        .unwrap_err();
        assert!(err_p.message.contains("Step 3"), "{}", err_p.message);

        let err_r = classify_fn(
            "c_ret_pair",
            true,
            &[],
            pair.ty_id,
            &types,
            &structs,
            &[],
            &mut layouts,
        )
        .unwrap_err();
        assert!(err_r.message.contains("Step 3"), "{}", err_r.message);
    }
}
