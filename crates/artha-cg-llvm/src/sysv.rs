//! Exact System V AMD64 aggregate classification (`psABI` §3.2.3).
//!
//! Coerces C-ABI struct arguments and return values into the LLVM 23 IR types
//! matching `clang` on `x86_64-unknown-linux-gnu` (Correction 4).

use artha_sema::layout::LayoutCache;
use artha_sema::{StructDef, TypeId, TypeInterner, TypeKind};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RegClass {
    NoClass,
    Integer,
    Sse,
    Memory,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Eightbyte {
    pub class: RegClass,
    pub size: u8,
    pub has_f64: bool,
    pub f32_count: u8,
}

impl Default for Eightbyte {
    fn default() -> Self {
        Eightbyte {
            class: RegClass::NoClass,
            size: 0,
            has_f64: false,
            f32_count: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassAbi {
    Ignore,
    Direct(DirectKind),
    IndirectByVal,
    /// Plain pointer to a caller-owned aligned copy (no `byval` attribute).
    /// Matches Microsoft x64 (`x86_64-pc-windows-msvc`) indirect aggregate passing
    /// as emitted by MSVC `cl.exe` and `clang-cl` / `clang`.
    IndirectPtr,
    IndirectSret,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DirectKind {
    Scalar,
    One(Eightbyte),
    Two(Eightbyte, Eightbyte),
}

fn merge_class(a: RegClass, b: RegClass) -> RegClass {
    if a == b {
        return a;
    }
    if a == RegClass::NoClass {
        return b;
    }
    if b == RegClass::NoClass {
        return a;
    }
    if a == RegClass::Memory || b == RegClass::Memory {
        return RegClass::Memory;
    }
    if a == RegClass::Integer || b == RegClass::Integer {
        return RegClass::Integer;
    }
    RegClass::Sse
}

fn classify_fields(
    ty: TypeId,
    base_offset: u64,
    types: &TypeInterner,
    structs: &[StructDef],
    enums: &[artha_sema::EnumDef],
    layouts: &mut LayoutCache,
    slots: &mut [Eightbyte; 2],
) {
    let lay = layouts.layout_of_all(ty, types, structs, enums);
    match types.kind(ty).clone() {
        TypeKind::Unit | TypeKind::Never => {}
        TypeKind::Struct(sid) => {
            let def = &structs[sid.0 as usize];
            for (fi, f) in def.fields.iter().enumerate() {
                classify_fields(
                    f.ty,
                    base_offset + lay.field_offsets[fi],
                    types,
                    structs,
                    enums,
                    layouts,
                    slots,
                );
            }
        }
        TypeKind::Enum(_) => {
            if lay.size == 0 {
                return;
            }
            // Enum layout in LLVM matches `{ [n_chunks x chunk_ty] }` (integer chunks),
            // so classify each occupied eightbyte as Integer.
            let mut off = 0u64;
            while off < lay.size {
                let abs_off = base_offset + off;
                let idx = (abs_off / 8) as usize;
                if idx >= 2 {
                    slots[0].class = RegClass::Memory;
                    return;
                }
                let step = (8 - (abs_off % 8)).min(lay.size - off);
                let end_in_slot = ((abs_off % 8) + step) as u8;
                slots[idx].class = merge_class(slots[idx].class, RegClass::Integer);
                if end_in_slot > slots[idx].size {
                    slots[idx].size = end_in_slot;
                }
                off += step;
            }
        }
        TypeKind::Slice { .. } => {
            slots[0] = Eightbyte { class: RegClass::Integer, size: 8, has_f64: false, f32_count: 0 };
            slots[1] = Eightbyte { class: RegClass::Integer, size: 8, has_f64: false, f32_count: 0 };
        }
        TypeKind::Array { elem, len } => {
            let el = layouts.layout_of_all(elem, types, structs, enums);
            for i in 0..len {
                classify_fields(elem, base_offset + i * el.size, types, structs, enums, layouts, slots);
            }
        }
        other => {
            let idx = (base_offset / 8) as usize;
            if idx >= 2 {
                slots[0].class = RegClass::Memory;
                return;
            }
            let end_in_slot = ((base_offset % 8) + lay.size) as u8;
            let (cls, is_f64, is_f32) = match other {
                TypeKind::F64 => (RegClass::Sse, true, false),
                TypeKind::F32 => (RegClass::Sse, false, true),
                _ => (RegClass::Integer, false, false),
            };
            if base_offset % lay.align != 0 || end_in_slot > 8 {
                slots[idx].class = RegClass::Memory;
                return;
            }
            slots[idx].class = merge_class(slots[idx].class, cls);
            if end_in_slot > slots[idx].size {
                slots[idx].size = end_in_slot;
            }
            if is_f64 {
                slots[idx].has_f64 = true;
            }
            if is_f32 {
                slots[idx].f32_count += 1;
            }
        }
    }
}

pub fn classify_type(
    ty: TypeId,
    types: &TypeInterner,
    structs: &[StructDef],
    enums: &[artha_sema::EnumDef],
    layouts: &mut LayoutCache,
    is_return: bool,
) -> PassAbi {
    match types.kind(ty) {
        TypeKind::Unit | TypeKind::Never => PassAbi::Ignore,
        TypeKind::Enum(_) => {
            let lay = layouts.layout_of_all(ty, types, structs, enums);
            if lay.enum_payload_size == 0 {
                return PassAbi::Direct(DirectKind::Scalar);
            }
            if lay.size > 16 {
                return if is_return {
                    PassAbi::IndirectSret
                } else {
                    PassAbi::IndirectByVal
                };
            }
            let mut slots = [Eightbyte::default(); 2];
            classify_fields(ty, 0, types, structs, enums, layouts, &mut slots);
            if slots[0].class == RegClass::Memory || slots[1].class == RegClass::Memory {
                return if is_return {
                    PassAbi::IndirectSret
                } else {
                    PassAbi::IndirectByVal
                };
            }
            if slots[1].class == RegClass::NoClass {
                PassAbi::Direct(DirectKind::One(slots[0]))
            } else {
                PassAbi::Direct(DirectKind::Two(slots[0], slots[1]))
            }
        }
        TypeKind::Slice { .. } => PassAbi::Direct(DirectKind::Two(
            Eightbyte { class: RegClass::Integer, size: 8, has_f64: false, f32_count: 0 },
            Eightbyte { class: RegClass::Integer, size: 8, has_f64: false, f32_count: 0 },
        )),
        TypeKind::Struct(_) => {
            let lay = layouts.layout_of_all(ty, types, structs, enums);
            if lay.size == 0 {
                return PassAbi::Ignore;
            }
            if lay.size > 16 {
                return if is_return {
                    PassAbi::IndirectSret
                } else {
                    PassAbi::IndirectByVal
                };
            }
            let mut slots = [Eightbyte::default(); 2];
            classify_fields(ty, 0, types, structs, enums, layouts, &mut slots);
            if slots[0].class == RegClass::Memory || slots[1].class == RegClass::Memory {
                return if is_return {
                    PassAbi::IndirectSret
                } else {
                    PassAbi::IndirectByVal
                };
            }
            if slots[1].class == RegClass::NoClass {
                PassAbi::Direct(DirectKind::One(slots[0]))
            } else {
                PassAbi::Direct(DirectKind::Two(slots[0], slots[1]))
            }
        }
        _ => PassAbi::Direct(DirectKind::Scalar),
    }
}

#[derive(Clone, Debug)]
pub struct FnAbi {
    pub ret: PassAbi,
    pub args: Vec<PassAbi>,
}

/// Classifies an entire function signature tracking SysV AMD64 register exhaustion
/// (6 GPR arg regs, 8 SSE arg regs; `sret` consumes 1 GPR reg).
pub fn classify_fn(
    param_tys: &[(TypeId, bool /* is_inout */)],
    ret_ty: TypeId,
    types: &TypeInterner,
    structs: &[StructDef],
    enums: &[artha_sema::EnumDef],
    layouts: &mut LayoutCache,
) -> FnAbi {
    let ret = classify_type(ret_ty, types, structs, enums, layouts, true);
    let mut rem_int: i32 = if ret == PassAbi::IndirectSret { 5 } else { 6 };
    let mut rem_sse: i32 = 8;
    let mut args = Vec::with_capacity(param_tys.len());

    for &(ty, is_inout) in param_tys {
        if is_inout {
            if rem_int > 0 {
                rem_int -= 1;
            }
            args.push(PassAbi::Direct(DirectKind::Scalar));
            continue;
        }
        let mut abi = classify_type(ty, types, structs, enums, layouts, false);
        match &abi {
            PassAbi::Ignore | PassAbi::IndirectByVal | PassAbi::IndirectPtr | PassAbi::IndirectSret => {}
            PassAbi::Direct(DirectKind::Scalar) => {
                if matches!(types.kind(ty), TypeKind::F32 | TypeKind::F64) {
                    if rem_sse > 0 {
                        rem_sse -= 1;
                    }
                } else if rem_int > 0 {
                    rem_int -= 1;
                }
            }
            PassAbi::Direct(DirectKind::One(eb)) => {
                let (ni, ns) = if eb.class == RegClass::Sse { (0, 1) } else { (1, 0) };
                if rem_int >= ni && rem_sse >= ns {
                    rem_int -= ni;
                    rem_sse -= ns;
                } else {
                    abi = PassAbi::IndirectByVal;
                }
            }
            PassAbi::Direct(DirectKind::Two(e0, e1)) => {
                let ni = (e0.class == RegClass::Integer) as i32 + (e1.class == RegClass::Integer) as i32;
                let ns = (e0.class == RegClass::Sse) as i32 + (e1.class == RegClass::Sse) as i32;
                if rem_int >= ni && rem_sse >= ns {
                    rem_int -= ni;
                    rem_sse -= ns;
                } else {
                    abi = PassAbi::IndirectByVal;
                }
            }
        }
        args.push(abi);
    }

    FnAbi { ret, args }
}

#[cfg(test)]
mod tests {
    use super::*;
    use artha_sema::{FieldDef, TypeInterner};
    use artha_syntax::ast::ReprKind;
    use artha_syntax::{Span, Symbol};

    fn make_struct(
        id: u32,
        repr: ReprKind,
        types: &mut TypeInterner,
        fields: Vec<(&str, TypeId)>,
    ) -> StructDef {
        let sid = artha_sema::StructId(id);
        let ty_id = types.intern(TypeKind::Struct(sid));
        StructDef {
            id: sid,
            is_pub: true,
            file: artha_syntax::FileId(0),
            name: Symbol(id),
            name_str: format!("S{id}"),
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
    fn sysv_classification_matches_psabi() {
        let mut types = TypeInterner::new();
        let mut layouts = LayoutCache::new();
        let s_mixed8 = make_struct(0, ReprKind::C, &mut types, vec![("a", TypeInterner::I32), ("b", TypeInterner::F32)]);
        let s_ff8 = make_struct(1, ReprKind::C, &mut types, vec![("a", TypeInterner::F32), ("b", TypeInterner::F32)]);
        let s_fd16 = make_struct(2, ReprKind::C, &mut types, vec![("a", TypeInterner::F64), ("b", TypeInterner::I32), ("c", TypeInterner::I32)]);
        let s_big24 = make_struct(3, ReprKind::C, &mut types, vec![("a", TypeInterner::I64), ("b", TypeInterner::I64), ("c", TypeInterner::U8)]);
        let structs = vec![s_mixed8.clone(), s_ff8.clone(), s_fd16.clone(), s_big24.clone()];

        // { i32, f32 } -> merged INTEGER eightbyte
        match classify_type(s_mixed8.ty_id, &types, &structs, &[], &mut layouts, true) {
            PassAbi::Direct(DirectKind::One(eb)) => assert_eq!(eb.class, RegClass::Integer),
            other => panic!("unexpected {other:?}"),
        }
        // { f32, f32 } -> SSE with 2 f32s (<2 x float>)
        match classify_type(s_ff8.ty_id, &types, &structs, &[], &mut layouts, true) {
            PassAbi::Direct(DirectKind::One(eb)) => {
                assert_eq!(eb.class, RegClass::Sse);
                assert_eq!(eb.f32_count, 2);
            }
            other => panic!("unexpected {other:?}"),
        }
        // { f64, i32, i32 } -> SSE + INTEGER
        match classify_type(s_fd16.ty_id, &types, &structs, &[], &mut layouts, true) {
            PassAbi::Direct(DirectKind::Two(e0, e1)) => {
                assert_eq!(e0.class, RegClass::Sse);
                assert_eq!(e1.class, RegClass::Integer);
            }
            other => panic!("unexpected {other:?}"),
        }
        // 24-byte struct -> sret / byval
        assert_eq!(classify_type(s_big24.ty_id, &types, &structs, &[], &mut layouts, true), PassAbi::IndirectSret);
        assert_eq!(classify_type(s_big24.ty_id, &types, &structs, &[], &mut layouts, false), PassAbi::IndirectByVal);
        assert_eq!(layouts.layout_of(s_big24.ty_id, &types, &structs).size, 24);
    }
}
