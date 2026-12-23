//! Deterministic type layout computation (`#[repr(C)]` and `#[repr(artha)]`, ABI.md §2–§3).

use crate::{StructDef, StructId, TypeId, TypeInterner, TypeKind};
use artha_syntax::ast::ReprKind;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeLayout {
    pub size: u64,
    pub align: u64,
    /// Physical field offsets indexed by logical (declaration) field index!
    pub field_offsets: Vec<u64>,
    /// Physical layout order: list of logical field indices in memory order.
    pub physical_order: Vec<usize>,
}

#[derive(Default)]
pub struct LayoutCache {
    cache: HashMap<TypeId, TypeLayout>,
}

#[inline]
pub fn align_up(offset: u64, align: u64) -> u64 {
    if align <= 1 {
        return offset;
    }
    let rem = offset % align;
    if rem == 0 {
        offset
    } else {
        offset + (align - rem)
    }
}

impl LayoutCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn layout_of(
        &mut self,
        ty: TypeId,
        types: &TypeInterner,
        structs: &[StructDef],
    ) -> TypeLayout {
        if let Some(l) = self.cache.get(&ty) {
            return l.clone();
        }
        let layout = match types.kind(ty).clone() {
            TypeKind::Unit | TypeKind::Never => TypeLayout {
                size: 0,
                align: 1,
                field_offsets: Vec::new(),
                physical_order: Vec::new(),
            },
            TypeKind::Bool | TypeKind::I8 | TypeKind::U8 => scalar(1),
            TypeKind::I16 | TypeKind::U16 => scalar(2),
            TypeKind::I32 | TypeKind::U32 | TypeKind::F32 | TypeKind::Char => scalar(4),
            TypeKind::I64 | TypeKind::U64 | TypeKind::ISize | TypeKind::USize | TypeKind::F64 | TypeKind::RawPtr { .. } => scalar(8),
            TypeKind::Error => scalar(4),
            TypeKind::Array { elem, len } => {
                let el = self.layout_of(elem, types, structs);
                TypeLayout {
                    size: el.size.saturating_mul(len),
                    align: el.align,
                    field_offsets: Vec::new(),
                    physical_order: Vec::new(),
                }
            }
            TypeKind::Struct(sid) => self.compute_struct(sid, types, structs),
        };
        self.cache.insert(ty, layout.clone());
        layout
    }

    fn compute_struct(
        &mut self,
        sid: StructId,
        types: &TypeInterner,
        structs: &[StructDef],
    ) -> TypeLayout {
        let def = &structs[sid.0 as usize];
        let field_layouts: Vec<TypeLayout> = def
            .fields
            .iter()
            .map(|f| self.layout_of(f.ty, types, structs))
            .collect();

        let mut order: Vec<usize> = (0..def.fields.len()).collect();
        if def.repr == ReprKind::Artha {
            // Sort descending by alignment, tie-breaking stably by declaration order.
            order.sort_by(|&a, &b| field_layouts[b].align.cmp(&field_layouts[a].align));
        }

        let mut offset = 0u64;
        let mut max_align = 1u64;
        let mut field_offsets = vec![0u64; def.fields.len()];
        for &fi in &order {
            let fl = &field_layouts[fi];
            max_align = max_align.max(fl.align);
            offset = align_up(offset, fl.align);
            field_offsets[fi] = offset;
            offset += fl.size;
        }
        let size = align_up(offset, max_align);
        TypeLayout {
            size,
            align: max_align,
            field_offsets,
            physical_order: order,
        }
    }
}

fn scalar(n: u64) -> TypeLayout {
    TypeLayout {
        size: n,
        align: n,
        field_offsets: Vec::new(),
        physical_order: Vec::new(),
    }
}
