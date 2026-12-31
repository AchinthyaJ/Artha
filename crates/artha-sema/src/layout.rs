//! Deterministic type layout computation (`#[repr(C)]` and `#[repr(artha)]`, ABI.md §2–§3).

use crate::{EnumDef, EnumId, StructDef, StructId, TypeId, TypeInterner, TypeKind};
use artha_syntax::ast::ReprKind;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeLayout {
    pub size: u64,
    pub align: u64,
    pub field_offsets: Vec<u64>,
    pub physical_order: Vec<usize>,
    /// For enums: byte offset of the payload region (and tag size: 1 or 4).
    pub enum_tag_size: u64,
    pub enum_payload_offset: u64,
    pub enum_payload_size: u64,
}

pub struct LayoutCache {
    pointer_bytes: u64,
    cache: HashMap<TypeId, TypeLayout>,
}

impl Default for LayoutCache {
    fn default() -> Self {
        LayoutCache {
            pointer_bytes: 8,
            cache: HashMap::new(),
        }
    }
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

    pub fn with_pointer_width(pointer_bytes: u64) -> Self {
        debug_assert!(pointer_bytes == 4 || pointer_bytes == 8, "pointer width must be 4 or 8 bytes");
        LayoutCache {
            pointer_bytes,
            cache: HashMap::new(),
        }
    }

    pub fn pointer_bytes(&self) -> u64 {
        self.pointer_bytes
    }

    pub fn layout_of(
        &mut self,
        ty: TypeId,
        types: &TypeInterner,
        structs: &[StructDef],
    ) -> TypeLayout {
        self.layout_of_all(ty, types, structs, &[])
    }

    pub fn layout_of_all(
        &mut self,
        ty: TypeId,
        types: &TypeInterner,
        structs: &[StructDef],
        enums: &[EnumDef],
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
                enum_tag_size: 0,
                enum_payload_offset: 0,
                enum_payload_size: 0,
            },
            TypeKind::Bool | TypeKind::I8 | TypeKind::U8 => scalar(1),
            TypeKind::I16 | TypeKind::U16 => scalar(2),
            TypeKind::I32 | TypeKind::U32 | TypeKind::F32 | TypeKind::Char => scalar(4),
            TypeKind::I64 | TypeKind::U64 | TypeKind::F64 => scalar(8),
            TypeKind::ISize | TypeKind::USize | TypeKind::RawPtr { .. } => {
                scalar(self.pointer_bytes)
            }
            TypeKind::Slice { .. } => TypeLayout {
                size: self.pointer_bytes * 2,
                align: self.pointer_bytes,
                field_offsets: vec![0, self.pointer_bytes],
                physical_order: vec![0, 1],
                enum_tag_size: 0,
                enum_payload_offset: 0,
                enum_payload_size: 0,
            },
            // { ptr: *mut T, len: usize, cap: usize } — layout parameterized by target pointer width.
            TypeKind::GrowArray { .. } => TypeLayout {
                size: self.pointer_bytes * 3,
                align: self.pointer_bytes,
                field_offsets: vec![0, self.pointer_bytes, self.pointer_bytes * 2],
                physical_order: vec![0, 1, 2],
                enum_tag_size: 0,
                enum_payload_offset: 0,
                enum_payload_size: 0,
            },
            TypeKind::Error => scalar(4),
            TypeKind::Array { elem, len } => {
                let el = self.layout_of_all(elem, types, structs, enums);
                TypeLayout {
                    size: el.size.saturating_mul(len),
                    align: el.align,
                    field_offsets: Vec::new(),
                    physical_order: Vec::new(),
                    enum_tag_size: 0,
                    enum_payload_offset: 0,
                    enum_payload_size: 0,
                }
            }
            TypeKind::Struct(sid) => self.compute_struct(sid, types, structs, enums),
            TypeKind::Enum(eid) => self.compute_enum(eid, types, structs, enums),
        };
        self.cache.insert(ty, layout.clone());
        layout
    }

    fn compute_struct(
        &mut self,
        sid: StructId,
        types: &TypeInterner,
        structs: &[StructDef],
        enums: &[EnumDef],
    ) -> TypeLayout {
        let def = &structs[sid.0 as usize];
        let field_layouts: Vec<TypeLayout> = def
            .fields
            .iter()
            .map(|f| self.layout_of_all(f.ty, types, structs, enums))
            .collect();

        let mut order: Vec<usize> = (0..def.fields.len()).collect();
        if def.repr == ReprKind::Artha {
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
            enum_tag_size: 0,
            enum_payload_offset: 0,
            enum_payload_size: 0,
        }
    }

    fn compute_enum(
        &mut self,
        eid: EnumId,
        types: &TypeInterner,
        structs: &[StructDef],
        enums: &[EnumDef],
    ) -> TypeLayout {
        let def = &enums[eid.0 as usize];
        let tag_size: u64 = if def.variants.len() <= 256 { 1 } else { 4 };
        let mut max_align = tag_size;
        let mut max_payload_size = 0u64;
        for v in &def.variants {
            let mut off = 0u64;
            let mut v_align = 1u64;
            for &fty in &v.fields {
                let fl = self.layout_of_all(fty, types, structs, enums);
                v_align = v_align.max(fl.align);
                off = align_up(off, fl.align);
                off += fl.size;
            }
            let v_size = align_up(off, v_align);
            max_align = max_align.max(v_align);
            max_payload_size = max_payload_size.max(v_size);
        }
        let payload_off = align_up(tag_size, max_align);
        let size = if max_payload_size == 0 {
            tag_size
        } else {
            align_up(payload_off + max_payload_size, max_align)
        };
        TypeLayout {
            size,
            align: max_align,
            field_offsets: Vec::new(),
            physical_order: Vec::new(),
            enum_tag_size: tag_size,
            enum_payload_offset: payload_off,
            enum_payload_size: max_payload_size,
        }
    }
}

fn scalar(n: u64) -> TypeLayout {
    TypeLayout {
        size: n,
        align: n,
        field_offsets: Vec::new(),
        physical_order: Vec::new(),
        enum_tag_size: 0,
        enum_payload_offset: 0,
        enum_payload_size: 0,
    }
}
