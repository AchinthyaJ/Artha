#![deny(unsafe_code)]

//! Backend-independent mid-level SSA IR (`AIR`) with explicit CFG verification
//! (ADR-003, ADR-004, ADR-006, ADR-012, ADR-014).

pub mod opt;
pub mod verify;

use artha_sema::layout::LayoutCache;
use artha_sema::{
    EnumDef, EnumId, FuncId, HirBlock, HirExpr, HirExprKind, HirFn, HirPattern, HirProgram,
    HirStmt, LocalId, ParamMode, StructDef, StructId, TypeFlags, TypeId, TypeInterner, TypeKind,
};
use artha_syntax::ast::{BinOp, UnaryOp};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UnwindMode {
    Abort,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OptLevel {
    Dev,
    Lean,
    ReleaseO2,
    ReleaseO3,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum OverflowMode {
    Trap,
    Wrap,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AliasProof {
    None,
    ProvenReadonly,
    ProvenExclusive,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct BlockId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ValueId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AirPhase {
    PreSsa,
    Ssa,
}

#[derive(Clone, Debug)]
pub struct AirParam {
    pub local: LocalId,
    pub ty: TypeId,
    pub mode: ParamMode,
    pub alias_proof: AliasProof,
}

#[derive(Clone, Debug)]
pub struct AirLocal {
    pub id: LocalId,
    pub ty: TypeId,
    pub is_inout_ptr: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum IntCmp {
    Eq,
    Ne,
    SLt,
    SLe,
    SGt,
    SGe,
    ULt,
    ULe,
    UGt,
    UGe,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum FloatCmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum InstKind {
    ConstInt(u64),
    ConstFloat(u64),
    ConstBool(bool),
    ConstUnit,
    ConstBytes(Vec<u8>),
    Param(u32),

    LoadLocal(LocalId),
    StoreLocal(LocalId, ValueId),
    StoreField(LocalId, Vec<(StructId, usize)>, ValueId),
    StoreElem {
        local: LocalId,
        field_path: Vec<(StructId, usize)>,
        index: ValueId,
        elem_ty: TypeId,
        len: u64,
        value: ValueId,
    },
    LocalAddr(LocalId),
    FieldAddr(ValueId, StructId, usize),
    LoadPtr(ValueId, TypeId),
    StorePtr(ValueId, ValueId),
    PtrAdd(ValueId, TypeId, ValueId),
    PtrToInt(ValueId),
    IntToPtr(ValueId),

    MakeStruct(StructId, Vec<ValueId>),
    ExtractField(ValueId, StructId, usize),
    MakeArray(TypeId /* elem */, Vec<ValueId>),
    LoadElem {
        base: ValueId,
        elem_ty: TypeId,
        len: u64,
        index: ValueId,
    },
    LoadLocalElem {
        local: LocalId,
        field_path: Vec<(StructId, usize)>,
        elem_ty: TypeId,
        len: u64,
        index: ValueId,
    },
    SliceFromLocal {
        local: LocalId,
        elem_ty: TypeId,
        len: u64,
    },
    SliceFromPtrLen {
        ptr: ValueId,
        len: ValueId,
    },
    FnAddr(FuncId),
    SliceLen(ValueId),
    SlicePtr(ValueId),
    SliceLoad {
        slice: ValueId,
        elem_ty: TypeId,
        index: ValueId,
    },
    SliceStore {
        slice_local: LocalId,
        elem_ty: TypeId,
        index: ValueId,
        value: ValueId,
    },
    MakeEnum {
        enum_id: EnumId,
        variant_idx: u32,
        fields: Vec<ValueId>,
    },
    ExtractEnumTag {
        val: ValueId,
        enum_id: EnumId,
    },
    ExtractEnumField {
        val: ValueId,
        enum_id: EnumId,
        variant_idx: u32,
        field_idx: usize,
    },
    EnumTagAtPtr {
        ptr: ValueId,
        enum_id: EnumId,
    },
    EnumFieldAddr {
        ptr: ValueId,
        enum_id: EnumId,
        variant_idx: u32,
        field_idx: usize,
    },
    Print {
        args: Vec<ValueId>,
        newline: bool,
    },

    Add(ValueId, ValueId, OverflowMode),
    Sub(ValueId, ValueId, OverflowMode),
    Mul(ValueId, ValueId, OverflowMode),
    SDiv(ValueId, ValueId),
    UDiv(ValueId, ValueId),
    SRem(ValueId, ValueId),
    URem(ValueId, ValueId),
    BitAnd(ValueId, ValueId),
    BitOr(ValueId, ValueId),
    BitXor(ValueId, ValueId),
    Shl(ValueId, ValueId, OverflowMode),
    LShr(ValueId, ValueId, OverflowMode),
    AShr(ValueId, ValueId, OverflowMode),
    Neg(ValueId),
    Not(ValueId),

    FAdd(ValueId, ValueId),
    FSub(ValueId, ValueId),
    FMul(ValueId, ValueId),
    FDiv(ValueId, ValueId),
    FNeg(ValueId),

    ICmp(IntCmp, ValueId, ValueId),
    FCmp(FloatCmp, ValueId, ValueId),

    Trunc(ValueId),
    ZExt(ValueId),
    SExt(ValueId),
    IntToFloat(ValueId, bool),
    FloatToInt(ValueId, bool),
    FloatCast(ValueId),

    Call(FuncId, Vec<ValueId>),
}

#[derive(Clone, Debug)]
pub struct InstData {
    pub kind: InstKind,
    pub ty: TypeId,
}

#[derive(Clone, Debug)]
pub enum Terminator {
    Jump(BlockId),
    Branch {
        cond: ValueId,
        then_bb: BlockId,
        else_bb: BlockId,
    },
    Return(Option<ValueId>),
    Trap,
    Unreachable,
}

#[derive(Clone, Debug)]
pub struct BlockData {
    pub insts: Vec<ValueId>,
    pub term: Terminator,
}

#[derive(Clone, Debug)]
pub struct AirFunction {
    pub id: FuncId,
    pub name: String,
    pub is_pub: bool,
    pub is_extern_c: bool,
    pub no_mangle: bool,
    pub params: Vec<AirParam>,
    pub ret: TypeId,
    pub locals: Vec<AirLocal>,
    pub blocks: Vec<BlockData>,
    pub insts: Vec<InstData>,
    pub phase: AirPhase,
    pub unwind: UnwindMode,
}

#[derive(Clone, Debug)]
pub struct AirModule {
    pub name: String,
    pub fns: Vec<AirFunction>,
    pub entry_fn: Option<FuncId>,
}

impl AirModule {
    pub fn total_insts(&self) -> usize {
        self.fns.iter().map(|f| f.insts.len()).sum()
    }

    pub fn format_text(&self, types: &TypeInterner) -> String {
        let mut out = String::new();
        for f in &self.fns {
            if f.is_extern_c {
                out.push_str(&format!("extern \"C\" fn @{}(", f.name));
            } else {
                out.push_str(&format!("fn @{}(", f.name));
            }
            for (i, p) in f.params.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let mode = match p.mode {
                    ParamMode::Let => "let",
                    ParamMode::Inout => "inout",
                    ParamMode::Sink => "sink",
                };
                out.push_str(&format!("%p{}: {} [{mode}/{:?}]", i, types.display(p.ty), p.alias_proof));
            }
            out.push_str(&format!(") -> {} [{:?}]\n", types.display(f.ret), f.unwind));
            if f.is_extern_c {
                continue;
            }
            for (bi, b) in f.blocks.iter().enumerate() {
                out.push_str(&format!("  bb{bi}:\n"));
                for &vid in &b.insts {
                    let inst = &f.insts[vid.0 as usize];
                    out.push_str(&format!("    v{}: {} = {:?}\n", vid.0, types.display(inst.ty), inst.kind));
                }
                out.push_str(&format!("    {:?}\n", b.term));
            }
            out.push('\n');
        }
        out
    }
}

#[derive(Clone, Debug)]
pub struct TargetSpec {
    pub triple: String,
    pub cpu: String,
    pub features: String,
    pub unwind: UnwindMode,
    pub pic: bool,
}

impl TargetSpec {
    pub fn host_x86_64_linux() -> Self {
        TargetSpec {
            triple: "x86_64-unknown-linux-gnu".to_owned(),
            cpu: "x86-64".to_owned(),
            features: String::new(),
            unwind: UnwindMode::Abort,
            pic: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ObjectArtifact {
    pub bytes: Vec<u8>,
    pub backend_name: &'static str,
    pub llvm_ir_text: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CodegenError {
    pub message: String,
}

impl CodegenError {
    pub fn new(msg: impl Into<String>) -> Self {
        CodegenError { message: msg.into() }
    }
}

pub trait CodegenBackend {
    fn name(&self) -> &'static str;
    fn compile_unit(
        &self,
        unit: &AirModule,
        types: &TypeInterner,
        structs: &[StructDef],
        enums: &[EnumDef],
        layouts: &mut LayoutCache,
        target: &TargetSpec,
        opt: OptLevel,
        verify_ir: bool,
        emit_ir_text: bool,
    ) -> Result<ObjectArtifact, CodegenError>;
}

pub fn lower_hir(module_name: &str, hir: &HirProgram, opt: OptLevel) -> AirModule {
    lower_hir_with_overflow(module_name, hir, opt, false)
}

pub fn lower_hir_with_overflow(
    module_name: &str,
    hir: &HirProgram,
    opt: OptLevel,
    force_trap: bool,
) -> AirModule {
    let overflow = if force_trap {
        OverflowMode::Trap
    } else {
        match opt {
            OptLevel::Dev => OverflowMode::Trap,
            OptLevel::Lean | OptLevel::ReleaseO2 | OptLevel::ReleaseO3 => OverflowMode::Wrap,
        }
    };

    let reachable = compute_reachable_fns(hir);
    let mut fns = Vec::with_capacity(reachable.len());
    for hf in &hir.fns {
        if reachable.contains(&hf.id) {
            fns.push(lower_fn(hf, &hir.types, &hir.structs, &hir.enums, overflow));
        }
    }
    // Densely remap FuncIds to 0..fns.len() so AIR stays compact and canonical.
    let mut remap: std::collections::HashMap<FuncId, FuncId> =
        std::collections::HashMap::with_capacity(fns.len());
    for (i, f) in fns.iter_mut().enumerate() {
        let new_id = FuncId(i as u32);
        remap.insert(f.id, new_id);
        f.id = new_id;
    }
    for f in &mut fns {
        for inst in &mut f.insts {
            match &mut inst.kind {
                InstKind::Call(callee, _) | InstKind::FnAddr(callee) => {
                    if let Some(&new_id) = remap.get(callee) {
                        *callee = new_id;
                    }
                }
                _ => {}
            }
        }
    }
    let entry_fn = hir.entry_fn.and_then(|id| remap.get(&id).copied());
    let mut module = AirModule {
        name: module_name.to_owned(),
        fns,
        entry_fn,
    };
    if !matches!(opt, OptLevel::Dev) {
        opt::optimize_module(&mut module, &hir.types);
    }
    module
}

/// Computes the exact set of transitively reachable HIR functions (including
/// `Drop` glue and `fn_addr` targets) before AIR lowering, AIR optimization, and
/// LLVM codegen. When no `entry_fn` exists (library `--emit-obj` mode), all
/// functions are preserved.
fn compute_reachable_fns(hir: &HirProgram) -> std::collections::HashSet<FuncId> {
    use std::collections::{HashMap, HashSet};

    if hir.entry_fn.is_none() {
        return hir.fns.iter().map(|f| f.id).collect();
    }

    let id_to_pos: HashMap<FuncId, usize> = hir
        .fns
        .iter()
        .enumerate()
        .map(|(i, f)| (f.id, i))
        .collect();

    let mut live: HashSet<FuncId> = HashSet::new();
    let mut work: Vec<FuncId> = Vec::new();
    let mut seen_types: HashSet<TypeId> = HashSet::new();
    let mut seen_structs: HashSet<StructId> = HashSet::new();
    let mut seen_enums: HashSet<EnumId> = HashSet::new();

    let mark_fn = |fid: FuncId, live: &mut HashSet<FuncId>, work: &mut Vec<FuncId>| {
        if id_to_pos.contains_key(&fid) && live.insert(fid) {
            work.push(fid);
        }
    };

    if let Some(entry) = hir.entry_fn {
        mark_fn(entry, &mut live, &mut work);
    }
    for hf in &hir.fns {
        if hf.no_mangle && !hf.is_extern_c {
            mark_fn(hf.id, &mut live, &mut work);
        }
    }

    fn mark_type(
        ty: TypeId,
        hir: &HirProgram,
        seen_types: &mut HashSet<TypeId>,
        seen_structs: &mut HashSet<StructId>,
        seen_enums: &mut HashSet<EnumId>,
        live: &mut HashSet<FuncId>,
        work: &mut Vec<FuncId>,
        id_to_pos: &HashMap<FuncId, usize>,
    ) {
        if !seen_types.insert(ty) {
            return;
        }
        match hir.types.kind(ty).clone() {
            TypeKind::Struct(sid) => {
                mark_struct(sid, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            TypeKind::Enum(eid) => {
                mark_enum(eid, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            TypeKind::Array { elem, .. }
            | TypeKind::Slice { elem, .. }
            | TypeKind::RawPtr { inner: elem, .. }
            | TypeKind::GrowArray { elem } => {
                mark_type(elem, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            _ => {}
        }
    }

    fn mark_struct(
        sid: StructId,
        hir: &HirProgram,
        seen_types: &mut HashSet<TypeId>,
        seen_structs: &mut HashSet<StructId>,
        seen_enums: &mut HashSet<EnumId>,
        live: &mut HashSet<FuncId>,
        work: &mut Vec<FuncId>,
        id_to_pos: &HashMap<FuncId, usize>,
    ) {
        if !seen_structs.insert(sid) {
            return;
        }
        if let Some(sd) = hir.structs.get(sid.0 as usize) {
            if let Some(df) = sd.drop_fn {
                if id_to_pos.contains_key(&df) && live.insert(df) {
                    work.push(df);
                }
            }
            for f in &sd.fields {
                mark_type(f.ty, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
        }
    }

    fn mark_enum(
        eid: EnumId,
        hir: &HirProgram,
        seen_types: &mut HashSet<TypeId>,
        seen_structs: &mut HashSet<StructId>,
        seen_enums: &mut HashSet<EnumId>,
        live: &mut HashSet<FuncId>,
        work: &mut Vec<FuncId>,
        id_to_pos: &HashMap<FuncId, usize>,
    ) {
        if !seen_enums.insert(eid) {
            return;
        }
        if let Some(ed) = hir.enums.get(eid.0 as usize) {
            if let Some(df) = ed.drop_fn {
                if id_to_pos.contains_key(&df) && live.insert(df) {
                    work.push(df);
                }
            }
            for v in &ed.variants {
                for &fty in &v.fields {
                    mark_type(fty, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                }
            }
        }
    }

    fn walk_block(
        b: &HirBlock,
        hir: &HirProgram,
        seen_types: &mut HashSet<TypeId>,
        seen_structs: &mut HashSet<StructId>,
        seen_enums: &mut HashSet<EnumId>,
        live: &mut HashSet<FuncId>,
        work: &mut Vec<FuncId>,
        id_to_pos: &HashMap<FuncId, usize>,
    ) {
        mark_type(b.ty, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
        for s in &b.stmts {
            walk_stmt(s, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
        }
        if let Some(tail) = &b.tail {
            walk_expr(tail, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
        }
    }

    fn walk_stmt(
        s: &HirStmt,
        hir: &HirProgram,
        seen_types: &mut HashSet<TypeId>,
        seen_structs: &mut HashSet<StructId>,
        seen_enums: &mut HashSet<EnumId>,
        live: &mut HashSet<FuncId>,
        work: &mut Vec<FuncId>,
        id_to_pos: &HashMap<FuncId, usize>,
    ) {
        match s {
            HirStmt::Let { init, .. } => {
                walk_expr(init, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirStmt::Assign {
                field_path,
                index,
                value,
                ..
            } => {
                for &(sid, _) in field_path {
                    mark_struct(sid, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                }
                if let Some(idx) = index {
                    walk_expr(idx, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                }
                walk_expr(value, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirStmt::Expr(e) => {
                walk_expr(e, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirStmt::Return(Some(e), _) => {
                walk_expr(e, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirStmt::Return(None, _) | HirStmt::Break(_) | HirStmt::Continue(_) => {}
        }
    }

    fn walk_expr(
        e: &HirExpr,
        hir: &HirProgram,
        seen_types: &mut HashSet<TypeId>,
        seen_structs: &mut HashSet<StructId>,
        seen_enums: &mut HashSet<EnumId>,
        live: &mut HashSet<FuncId>,
        work: &mut Vec<FuncId>,
        id_to_pos: &HashMap<FuncId, usize>,
    ) {
        mark_type(e.ty, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
        match &e.kind {
            HirExprKind::IntLit(_)
            | HirExprKind::FloatLit(_)
            | HirExprKind::BoolLit(_)
            | HirExprKind::CharLit(_)
            | HirExprKind::StrLit(_)
            | HirExprKind::UnitLit
            | HirExprKind::Local(_)
            | HirExprKind::AddrOf { .. }
            | HirExprKind::SliceFromArray { .. }
            | HirExprKind::Error => {}
            HirExprKind::FnAddr { callee } => {
                if id_to_pos.contains_key(callee) && live.insert(*callee) {
                    work.push(*callee);
                }
            }
            HirExprKind::Call { callee, args } => {
                if id_to_pos.contains_key(callee) && live.insert(*callee) {
                    work.push(*callee);
                }
                for a in args {
                    walk_expr(&a.expr, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                }
            }
            HirExprKind::StructLit { struct_id, fields } => {
                mark_struct(*struct_id, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                for f in fields {
                    walk_expr(f, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                }
            }
            HirExprKind::Field { base, struct_id, .. } => {
                mark_struct(*struct_id, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(base, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::ArrayLit { elem, elems } => {
                mark_type(*elem, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                for el in elems {
                    walk_expr(el, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                }
            }
            HirExprKind::Index { base, elem, index, .. } => {
                mark_type(*elem, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(base, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(index, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::SliceFromGrow { struct_id, elem, .. } => {
                mark_struct(*struct_id, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                mark_type(*elem, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::SliceFromStr { str_expr, struct_id } => {
                mark_struct(*struct_id, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(str_expr, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::SliceFromRawParts { ptr, len } => {
                walk_expr(ptr, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(len, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::SlicePtr { slice } | HirExprKind::SliceLen { slice } => {
                walk_expr(slice, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::SliceIndex { slice, elem, index } => {
                mark_type(*elem, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(slice, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(index, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::SliceStore { elem, index, value, .. } => {
                mark_type(*elem, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(index, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(value, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::PtrDeref { ptr, elem }
            | HirExprKind::PtrRead { ptr, elem }
            | HirExprKind::DropInPlace { ptr, elem } => {
                mark_type(*elem, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(ptr, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::PtrStore { ptr, elem, value } => {
                mark_type(*elem, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(ptr, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(value, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::PtrAdd { ptr, elem, offset } => {
                mark_type(*elem, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(ptr, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(offset, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::PtrIsNull { ptr } => {
                walk_expr(ptr, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::EnumLit { enum_id, fields, .. } => {
                mark_enum(*enum_id, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                for f in fields {
                    walk_expr(f, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                walk_expr(scrutinee, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                for arm in arms {
                    if let HirPattern::Variant { enum_id, .. } = &arm.pat {
                        mark_enum(*enum_id, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                    }
                    walk_block(&arm.body, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                }
            }
            HirExprKind::Print { args, .. } => {
                for a in args {
                    walk_expr(a, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                }
            }
            HirExprKind::Unary { expr, .. } => {
                walk_expr(expr, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::Binary { lhs, rhs, .. } | HirExprKind::WrappingBinary { lhs, rhs, .. } => {
                walk_expr(lhs, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(rhs, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::Cast { expr, to } => {
                mark_type(*to, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_expr(expr, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::If { cond, then_block, else_block } => {
                walk_expr(cond, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_block(then_block, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                if let Some(eb) = else_block {
                    walk_block(eb, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                }
            }
            HirExprKind::While { cond, body } => {
                walk_expr(cond, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_block(body, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::ForLoop { cond, step, body } => {
                walk_expr(cond, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_stmt(step, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
                walk_block(body, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
            HirExprKind::Loop { body } | HirExprKind::Unsafe { body } | HirExprKind::Block(body) => {
                walk_block(body, hir, seen_types, seen_structs, seen_enums, live, work, id_to_pos);
            }
        }
    }

    while let Some(fid) = work.pop() {
        let Some(&pos) = id_to_pos.get(&fid) else {
            continue;
        };
        let hf = &hir.fns[pos];
        for p in &hf.params {
            mark_type(p.ty, hir, &mut seen_types, &mut seen_structs, &mut seen_enums, &mut live, &mut work, &id_to_pos);
        }
        for l in &hf.locals {
            mark_type(l.ty, hir, &mut seen_types, &mut seen_structs, &mut seen_enums, &mut live, &mut work, &id_to_pos);
        }
        mark_type(hf.ret, hir, &mut seen_types, &mut seen_structs, &mut seen_enums, &mut live, &mut work, &id_to_pos);
        if let Some(body) = &hf.body {
            walk_block(body, hir, &mut seen_types, &mut seen_structs, &mut seen_enums, &mut live, &mut work, &id_to_pos);
        }
    }

    live
}

fn lower_fn(hf: &HirFn, types: &TypeInterner, structs: &[StructDef], enums: &[EnumDef], overflow: OverflowMode) -> AirFunction {
    let params: Vec<AirParam> = hf
        .params
        .iter()
        .map(|p| AirParam {
            local: p.local,
            ty: p.ty,
            mode: p.mode,
            // Correction 1: NEVER emit `noalias`/`readonly` blindly from syntax.
            alias_proof: AliasProof::None,
        })
        .collect();
    let locals: Vec<AirLocal> = hf
        .locals
        .iter()
        .map(|l| AirLocal {
            id: l.id,
            ty: l.ty,
            is_inout_ptr: l.is_param_inout,
        })
        .collect();

    let mut f = AirFunction {
        id: hf.id,
        name: hf.name_str.clone(),
        is_pub: hf.is_pub,
        is_extern_c: hf.is_extern_c,
        no_mangle: hf.no_mangle,
        params,
        ret: hf.ret,
        locals,
        blocks: Vec::new(),
        insts: Vec::new(),
        phase: AirPhase::Ssa,
        unwind: UnwindMode::Abort,
    };

    if let Some(body) = &hf.body {
        let mut drop_flags: Vec<Option<LocalId>> = vec![None; hf.locals.len()];
        for l in &hf.locals {
            if !l.is_param_inout && types.flags(l.ty).has(TypeFlags::NEEDS_DROP) {
                let fid = LocalId(f.locals.len() as u32);
                f.locals.push(AirLocal {
                    id: fid,
                    ty: TypeInterner::BOOL,
                    is_inout_ptr: false,
                });
                drop_flags[l.id.0 as usize] = Some(fid);
            }
        }
        let mut lb = FnLower {
            f: &mut f,
            types,
            structs,
            enums,
            overflow,
            cur_bb: BlockId(0),
            terminated: Vec::new(),
            loop_stack: Vec::new(),
            loop_scope_depth: Vec::new(),
            drop_registered: vec![false; hf.locals.len()],
            drop_flags,
            drop_scope_stack: vec![Vec::new()],
        };
        let entry = lb.new_block();
        lb.cur_bb = entry;
        // Initialize every drop flag to `false` up front so conditional moves never read uninit memory.
        for fid_opt in lb.drop_flags.clone() {
            if let Some(fid) = fid_opt {
                let fv = lb.emit(InstKind::ConstBool(false), TypeInterner::BOOL);
                lb.emit(InstKind::StoreLocal(fid, fv), TypeInterner::UNIT);
            }
        }
        for (i, p) in hf.params.iter().enumerate() {
            let pv = lb.emit(InstKind::Param(i as u32), p.ty);
            lb.emit(InstKind::StoreLocal(p.local, pv), TypeInterner::UNIT);
            if p.mode == ParamMode::Sink && types.flags(p.ty).has(TypeFlags::NEEDS_DROP) {
                if let Some(fid) = lb.drop_flags[p.local.0 as usize] {
                    let tv = lb.emit(InstKind::ConstBool(true), TypeInterner::BOOL);
                    lb.emit(InstKind::StoreLocal(fid, tv), TypeInterner::UNIT);
                    lb.drop_scope_stack[0].push((p.local, p.ty, fid));
                    lb.drop_registered[p.local.0 as usize] = true;
                }
            }
        }
        let val = lb.lower_block(body);
        if !lb.is_terminated(lb.cur_bb) {
            lb.emit_drops_down_to(0, false);
            if hf.ret == TypeInterner::UNIT {
                lb.set_term(lb.cur_bb, Terminator::Return(None));
            } else if let Some(v) = val {
                lb.set_term(lb.cur_bb, Terminator::Return(Some(v)));
            } else {
                lb.set_term(lb.cur_bb, Terminator::Unreachable);
            }
        }
    }

    f
}

struct FnLower<'a> {
    f: &'a mut AirFunction,
    types: &'a TypeInterner,
    structs: &'a [StructDef],
    enums: &'a [EnumDef],
    overflow: OverflowMode,
    cur_bb: BlockId,
    terminated: Vec<bool>,
    loop_stack: Vec<(BlockId, BlockId)>,
    loop_scope_depth: Vec<usize>,
    drop_registered: Vec<bool>,
    drop_flags: Vec<Option<LocalId>>,
    drop_scope_stack: Vec<Vec<(LocalId, TypeId, LocalId)>>,
}

impl<'a> FnLower<'a> {
    fn new_block(&mut self) -> BlockId {
        let id = BlockId(self.f.blocks.len() as u32);
        self.f.blocks.push(BlockData {
            insts: Vec::new(),
            term: Terminator::Unreachable,
        });
        self.terminated.push(false);
        id
    }

    fn emit(&mut self, kind: InstKind, ty: TypeId) -> ValueId {
        let id = ValueId(self.f.insts.len() as u32);
        self.f.insts.push(InstData { kind, ty });
        self.f.blocks[self.cur_bb.0 as usize].insts.push(id);
        id
    }

    fn set_term(&mut self, bb: BlockId, term: Terminator) {
        self.f.blocks[bb.0 as usize].term = term;
        self.terminated[bb.0 as usize] = true;
    }

    fn is_terminated(&self, bb: BlockId) -> bool {
        self.terminated[bb.0 as usize]
    }

    fn emit_drop_at_ptr(&mut self, ptr: ValueId, ty: TypeId) {
        match self.types.kind(ty).clone() {
            TypeKind::Struct(sid) => {
                if let Some(df) = self.structs[sid.0 as usize].drop_fn {
                    self.emit(InstKind::Call(df, vec![ptr]), TypeInterner::UNIT);
                }
                // Drop fields in reverse declaration order (MEMORY_MODEL.md §2.7).
                let fields: Vec<(usize, TypeId)> = self.structs[sid.0 as usize]
                    .fields
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, fd)| self.types.flags(fd.ty).has(TypeFlags::NEEDS_DROP))
                    .map(|(i, fd)| (i, fd.ty))
                    .collect();
                for (fi, fty) in fields {
                    let fp = self.emit(InstKind::FieldAddr(ptr, sid, fi), fty);
                    self.emit_drop_at_ptr(fp, fty);
                }
            }
            TypeKind::Enum(eid) => {
                if let Some(df) = self.enums[eid.0 as usize].drop_fn {
                    self.emit(InstKind::Call(df, vec![ptr]), TypeInterner::UNIT);
                }
                // Automatic payload drop glue: inspect tag and drop active variant's
                // owning fields in reverse declaration order.
                let variants: Vec<(u32, Vec<(usize, TypeId)>)> = self.enums[eid.0 as usize]
                    .variants
                    .iter()
                    .enumerate()
                    .map(|(vi, vd)| {
                        let fs = vd
                            .fields
                            .iter()
                            .enumerate()
                            .rev()
                            .filter(|(_, &fty)| self.types.flags(fty).has(TypeFlags::NEEDS_DROP))
                            .map(|(fi, &fty)| (fi, fty))
                            .collect::<Vec<_>>();
                        (vi as u32, fs)
                    })
                    .filter(|(_, fs)| !fs.is_empty())
                    .collect();
                if !variants.is_empty() {
                    let tag = self.emit(
                        InstKind::EnumTagAtPtr { ptr, enum_id: eid },
                        TypeInterner::U32,
                    );
                    let end_bb = self.new_block();
                    for (vi, fs) in variants {
                        let drop_bb = self.new_block();
                        let next_bb = self.new_block();
                        let tv = self.emit(InstKind::ConstInt(vi as u64), TypeInterner::U32);
                        let eq = self.emit(InstKind::ICmp(IntCmp::Eq, tag, tv), TypeInterner::BOOL);
                        self.set_term(
                            self.cur_bb,
                            Terminator::Branch {
                                cond: eq,
                                then_bb: drop_bb,
                                else_bb: next_bb,
                            },
                        );
                        self.cur_bb = drop_bb;
                        for (fi, fty) in fs {
                            let fp = self.emit(
                                InstKind::EnumFieldAddr {
                                    ptr,
                                    enum_id: eid,
                                    variant_idx: vi,
                                    field_idx: fi,
                                },
                                fty,
                            );
                            self.emit_drop_at_ptr(fp, fty);
                        }
                        if !self.is_terminated(self.cur_bb) {
                            self.set_term(self.cur_bb, Terminator::Jump(end_bb));
                        }
                        self.cur_bb = next_bb;
                    }
                    if !self.is_terminated(self.cur_bb) {
                        self.set_term(self.cur_bb, Terminator::Jump(end_bb));
                    }
                    self.cur_bb = end_bb;
                }
            }
            _ => {}
        }
    }

    fn emit_drop_local_if_live(&mut self, lid: LocalId, ty: TypeId, flag_lid: LocalId, clear_flag: bool) {
        let is_live = self.emit(InstKind::LoadLocal(flag_lid), TypeInterner::BOOL);
        let drop_bb = self.new_block();
        let after_bb = self.new_block();
        self.set_term(self.cur_bb, Terminator::Branch { cond: is_live, then_bb: drop_bb, else_bb: after_bb });
        self.cur_bb = drop_bb;
        if clear_flag {
            let fv = self.emit(InstKind::ConstBool(false), TypeInterner::BOOL);
            self.emit(InstKind::StoreLocal(flag_lid, fv), TypeInterner::UNIT);
        }
        let addr = self.emit(InstKind::LocalAddr(lid), ty);
        self.emit_drop_at_ptr(addr, ty);
        if !self.is_terminated(self.cur_bb) {
            self.set_term(self.cur_bb, Terminator::Jump(after_bb));
        }
        self.cur_bb = after_bb;
    }

    fn emit_drops_down_to(&mut self, target_depth: usize, clear_flags: bool) {
        let mut to_drop = Vec::new();
        for scope in self.drop_scope_stack[target_depth..].iter().rev() {
            for &item in scope.iter().rev() {
                to_drop.push(item);
            }
        }
        for (lid, ty, flag_lid) in to_drop {
            if !self.is_terminated(self.cur_bb) {
                self.emit_drop_local_if_live(lid, ty, flag_lid, clear_flags);
            }
        }
    }

    fn lower_stmt(&mut self, s: &HirStmt) {
        match s {
            HirStmt::Let { local, init, .. } => {
                let v = self.lower_expr(init);
                if !self.is_terminated(self.cur_bb) {
                    self.emit(InstKind::StoreLocal(*local, v), TypeInterner::UNIT);
                    if let Some(fid) = self.drop_flags.get(local.0 as usize).copied().flatten() {
                        let tv = self.emit(InstKind::ConstBool(true), TypeInterner::BOOL);
                        self.emit(InstKind::StoreLocal(fid, tv), TypeInterner::UNIT);
                        if !self.drop_registered[local.0 as usize] {
                            let ty = self.f.locals[local.0 as usize].ty;
                            self.drop_scope_stack.last_mut().unwrap().push((*local, ty, fid));
                            self.drop_registered[local.0 as usize] = true;
                        }
                    }
                }
            }
            HirStmt::Assign {
                local,
                field_path,
                index,
                value,
                ..
            } => {
                let v = self.lower_expr(value);
                if !self.is_terminated(self.cur_bb) {
                    if let Some(idx_expr) = index {
                        let iv = self.lower_expr(idx_expr);
                        // Compute array type after optional field path
                        let mut cur_ty = self.f.locals[local.0 as usize].ty;
                        for &(sid, fidx) in field_path {
                            cur_ty = self.structs[sid.0 as usize].fields[fidx].ty;
                        }
                        let (elem_ty, len) = match self.types.kind(cur_ty) {
                            TypeKind::Array { elem, len } => (*elem, *len),
                            _ => (value.ty, 0),
                        };
                        // Safe runtime bounds check (SPEC §13: never OOB UB!)
                        let idx_u64 = if idx_expr.ty == TypeInterner::U64 || idx_expr.ty == TypeInterner::USIZE {
                            iv
                        } else {
                            self.emit(
                                if self.types.is_signed_int(idx_expr.ty) {
                                    InstKind::SExt(iv)
                                } else {
                                    InstKind::ZExt(iv)
                                },
                                TypeInterner::U64,
                            )
                        };
                        let len_v = self.emit(InstKind::ConstInt(len), TypeInterner::U64);
                        let oob = self.emit(InstKind::ICmp(IntCmp::UGe, idx_u64, len_v), TypeInterner::BOOL);
                        let trap_bb = self.new_block();
                        let ok_bb = self.new_block();
                        self.set_term(self.cur_bb, Terminator::Branch { cond: oob, then_bb: trap_bb, else_bb: ok_bb });
                        self.cur_bb = trap_bb;
                        self.set_term(self.cur_bb, Terminator::Trap);
                        self.cur_bb = ok_bb;
                        self.emit(
                            InstKind::StoreElem {
                                local: *local,
                                field_path: field_path.clone(),
                                index: idx_u64,
                                elem_ty,
                                len,
                                value: v,
                            },
                            TypeInterner::UNIT,
                        );
                    } else if field_path.is_empty() {
                        // An inout parameter borrows live storage. Its caller
                        // owns the drop flag, but replacement drops the old value here.
                        if self.f.locals[local.0 as usize].is_inout_ptr
                            && self.types.flags(value.ty).has(TypeFlags::NEEDS_DROP)
                        {
                            let addr = self.emit(InstKind::LocalAddr(*local), value.ty);
                            self.emit_drop_at_ptr(addr, value.ty);
                        }
                        if let Some(fid) = self.drop_flags.get(local.0 as usize).copied().flatten() {
                            let ty = self.f.locals[local.0 as usize].ty;
                            self.emit_drop_local_if_live(*local, ty, fid, true);
                        }
                        self.emit(InstKind::StoreLocal(*local, v), TypeInterner::UNIT);
                        if let Some(fid) = self.drop_flags.get(local.0 as usize).copied().flatten() {
                            let tv = self.emit(InstKind::ConstBool(true), TypeInterner::BOOL);
                            self.emit(InstKind::StoreLocal(fid, tv), TypeInterner::UNIT);
                            // Deferred-init `Drop` local: register so it drops on exit.
                            if !self.drop_registered[local.0 as usize] {
                                let ty = self.f.locals[local.0 as usize].ty;
                                self.drop_scope_stack[0].push((*local, ty, fid));
                                self.drop_registered[local.0 as usize] = true;
                            }
                        }
                    } else {
                        if self.types.flags(value.ty).has(TypeFlags::NEEDS_DROP) {
                            let root_ty = self.f.locals[local.0 as usize].ty;
                            let mut addr = self.emit(InstKind::LocalAddr(*local), root_ty);
                            for &(sid, idx) in field_path {
                                let ty = self.structs[sid.0 as usize].fields[idx].ty;
                                addr = self.emit(InstKind::FieldAddr(addr, sid, idx), ty);
                            }
                            self.emit_drop_at_ptr(addr, value.ty);
                        }
                        self.emit(
                            InstKind::StoreField(*local, field_path.clone(), v),
                            TypeInterner::UNIT,
                        );
                    }
                }
            }
            HirStmt::Expr(e) => {
                let _ = self.lower_expr(e);
            }
            HirStmt::Return(val_opt, _) => {
                let v = val_opt.as_ref().map(|e| self.lower_expr(e));
                if !self.is_terminated(self.cur_bb) {
                    self.emit_drops_down_to(0, true);
                    self.set_term(self.cur_bb, Terminator::Return(v));
                }
            }
            HirStmt::Break(_) => {
                if let Some(&(_, brk_bb)) = self.loop_stack.last() {
                    let depth = *self.loop_scope_depth.last().unwrap();
                    self.emit_drops_down_to(depth, true);
                    self.set_term(self.cur_bb, Terminator::Jump(brk_bb));
                }
            }
            HirStmt::Continue(_) => {
                if let Some(&(cont_bb, _)) = self.loop_stack.last() {
                    let depth = *self.loop_scope_depth.last().unwrap();
                    self.emit_drops_down_to(depth, true);
                    self.set_term(self.cur_bb, Terminator::Jump(cont_bb));
                }
            }
        }
    }

    fn lower_block(&mut self, b: &HirBlock) -> Option<ValueId> {
        let scope_depth = self.drop_scope_stack.len();
        self.drop_scope_stack.push(Vec::new());
        for s in &b.stmts {
            if self.is_terminated(self.cur_bb) {
                break;
            }
            self.lower_stmt(s);
        }
        let tail_val = if let Some(tail) = &b.tail {
            if !self.is_terminated(self.cur_bb) {
                Some(self.lower_expr(tail))
            } else {
                None
            }
        } else {
            None
        };
        if !self.is_terminated(self.cur_bb) {
            self.emit_drops_down_to(scope_depth, true);
        }
        self.drop_scope_stack.pop();
        tail_val
    }

    fn lower_expr(&mut self, e: &HirExpr) -> ValueId {
        match &e.kind {
            HirExprKind::IntLit(v) => self.emit(InstKind::ConstInt(*v as u64), e.ty),
            HirExprKind::CharLit(c) => self.emit(InstKind::ConstInt(*c as u64), e.ty),
            HirExprKind::FloatLit(v) => self.emit(InstKind::ConstFloat(v.to_bits()), e.ty),
            HirExprKind::BoolLit(b) => self.emit(InstKind::ConstBool(*b), TypeInterner::BOOL),
            HirExprKind::StrLit(bytes) => self.emit(InstKind::ConstBytes(bytes.clone()), e.ty),
            HirExprKind::UnitLit => self.emit(InstKind::ConstUnit, TypeInterner::UNIT),
            HirExprKind::Local(lid) => self.emit(InstKind::LoadLocal(*lid), e.ty),
            HirExprKind::StructLit { struct_id, fields } => {
                let vals: Vec<ValueId> = fields.iter().map(|f| self.lower_expr(f)).collect();
                self.emit(InstKind::MakeStruct(*struct_id, vals), e.ty)
            }
            HirExprKind::Field {
                base,
                struct_id,
                field_idx,
            } => {
                let bv = self.lower_expr(base);
                self.emit(InstKind::ExtractField(bv, *struct_id, *field_idx), e.ty)
            }
            HirExprKind::ArrayLit { elem, elems } => {
                let vals: Vec<ValueId> = elems.iter().map(|el| self.lower_expr(el)).collect();
                self.emit(InstKind::MakeArray(*elem, vals), e.ty)
            }
            HirExprKind::Index {
                base,
                elem,
                len,
                index,
            } => {
                // Zero-copy path: peel `Local(.field)*` so we GEP directly into `local_slots` instead of copying the whole array!
                let mut place: Option<(LocalId, Vec<(StructId, usize)>)> = None;
                {
                    let mut path = Vec::new();
                    let mut cur: &HirExpr = base;
                    loop {
                        match &cur.kind {
                            HirExprKind::Local(lid) => {
                                path.reverse();
                                place = Some((*lid, path));
                                break;
                            }
                            HirExprKind::Field { base: b, struct_id, field_idx } => {
                                path.push((*struct_id, *field_idx));
                                cur = b;
                            }
                            _ => break,
                        }
                    }
                }
                let bv = if place.is_none() {
                    Some(self.lower_expr(base))
                } else {
                    None
                };
                let iv = self.lower_expr(index);
                let idx_u64 = if index.ty == TypeInterner::U64 || index.ty == TypeInterner::USIZE {
                    iv
                } else if self.types.is_signed_int(index.ty) {
                    self.emit(InstKind::SExt(iv), TypeInterner::U64)
                } else {
                    self.emit(InstKind::ZExt(iv), TypeInterner::U64)
                };
                let len_v = self.emit(InstKind::ConstInt(*len), TypeInterner::U64);
                let oob = self.emit(InstKind::ICmp(IntCmp::UGe, idx_u64, len_v), TypeInterner::BOOL);
                let trap_bb = self.new_block();
                let ok_bb = self.new_block();
                self.set_term(self.cur_bb, Terminator::Branch { cond: oob, then_bb: trap_bb, else_bb: ok_bb });
                self.cur_bb = trap_bb;
                self.set_term(self.cur_bb, Terminator::Trap);
                self.cur_bb = ok_bb;
                if let Some((local, field_path)) = place {
                    self.emit(
                        InstKind::LoadLocalElem {
                            local,
                            field_path,
                            elem_ty: *elem,
                            len: *len,
                            index: idx_u64,
                        },
                        e.ty,
                    )
                } else {
                    self.emit(
                        InstKind::LoadElem {
                            base: bv.unwrap(),
                            elem_ty: *elem,
                            len: *len,
                            index: idx_u64,
                        },
                        e.ty,
                    )
                }
            }
            HirExprKind::SliceFromArray { local, elem, len, .. } => {
                self.emit(InstKind::SliceFromLocal { local: *local, elem_ty: *elem, len: *len }, e.ty)
            }
            HirExprKind::SliceFromGrow { local, struct_id, .. } => {
                let gv = self.emit(InstKind::LoadLocal(*local), self.f.locals[local.0 as usize].ty);
                let ptr_ty = self.structs[struct_id.0 as usize].fields[0].ty;
                let ptr = self.emit(InstKind::ExtractField(gv, *struct_id, 0), ptr_ty);
                let len = self.emit(InstKind::ExtractField(gv, *struct_id, 1), TypeInterner::USIZE);
                self.emit(InstKind::SliceFromPtrLen { ptr, len }, e.ty)
            }
            HirExprKind::SliceFromStr { str_expr, struct_id } => {
                let sv = self.lower_expr(str_expr);
                let ptr_ty = self.structs[struct_id.0 as usize].fields[0].ty;
                let ptr = self.emit(InstKind::ExtractField(sv, *struct_id, 0), ptr_ty);
                let len = self.emit(InstKind::ExtractField(sv, *struct_id, 1), TypeInterner::USIZE);
                self.emit(InstKind::SliceFromPtrLen { ptr, len }, e.ty)
            }
            HirExprKind::SliceFromRawParts { ptr, len } => {
                let pv = self.lower_expr(ptr);
                let lv = self.lower_expr(len);
                self.emit(InstKind::SliceFromPtrLen { ptr: pv, len: lv }, e.ty)
            }
            HirExprKind::FnAddr { callee } => {
                self.emit(InstKind::FnAddr(*callee), e.ty)
            }
            HirExprKind::SlicePtr { slice } => {
                let sv = self.lower_expr(slice);
                self.emit(InstKind::SlicePtr(sv), e.ty)
            }
            HirExprKind::SliceLen { slice } => {
                let sv = self.lower_expr(slice);
                self.emit(InstKind::SliceLen(sv), TypeInterner::USIZE)
            }
            HirExprKind::SliceIndex { slice, elem, index } => {
                let sv = self.lower_expr(slice);
                let iv = self.lower_expr(index);
                let idx_u64 = if index.ty == TypeInterner::U64 || index.ty == TypeInterner::USIZE {
                    iv
                } else if self.types.is_signed_int(index.ty) {
                    self.emit(InstKind::SExt(iv), TypeInterner::U64)
                } else {
                    self.emit(InstKind::ZExt(iv), TypeInterner::U64)
                };
                let len_v = self.emit(InstKind::SliceLen(sv), TypeInterner::U64);
                let oob = self.emit(InstKind::ICmp(IntCmp::UGe, idx_u64, len_v), TypeInterner::BOOL);
                let trap_bb = self.new_block();
                let ok_bb = self.new_block();
                self.set_term(self.cur_bb, Terminator::Branch { cond: oob, then_bb: trap_bb, else_bb: ok_bb });
                self.cur_bb = trap_bb;
                self.set_term(self.cur_bb, Terminator::Trap);
                self.cur_bb = ok_bb;
                self.emit(InstKind::SliceLoad { slice: sv, elem_ty: *elem, index: idx_u64 }, e.ty)
            }
            HirExprKind::SliceStore { slice_local, elem, index, value } => {
                let iv = self.lower_expr(index);
                let vv = self.lower_expr(value);
                let idx_u64 = if index.ty == TypeInterner::U64 || index.ty == TypeInterner::USIZE {
                    iv
                } else if self.types.is_signed_int(index.ty) {
                    self.emit(InstKind::SExt(iv), TypeInterner::U64)
                } else {
                    self.emit(InstKind::ZExt(iv), TypeInterner::U64)
                };
                let sv = self.emit(InstKind::LoadLocal(*slice_local), self.f.locals[slice_local.0 as usize].ty);
                let len_v = self.emit(InstKind::SliceLen(sv), TypeInterner::U64);
                let oob = self.emit(InstKind::ICmp(IntCmp::UGe, idx_u64, len_v), TypeInterner::BOOL);
                let trap_bb = self.new_block();
                let ok_bb = self.new_block();
                self.set_term(self.cur_bb, Terminator::Branch { cond: oob, then_bb: trap_bb, else_bb: ok_bb });
                self.cur_bb = trap_bb;
                self.set_term(self.cur_bb, Terminator::Trap);
                self.cur_bb = ok_bb;
                self.emit(InstKind::SliceStore { slice_local: *slice_local, elem_ty: *elem, index: idx_u64, value: vv }, TypeInterner::UNIT)
            }
            HirExprKind::PtrDeref { ptr, elem } | HirExprKind::PtrRead { ptr, elem } => {
                let pv = self.lower_expr(ptr);
                self.emit(InstKind::LoadPtr(pv, *elem), *elem)
            }
            HirExprKind::DropInPlace { ptr, elem } => {
                let pv = self.lower_expr(ptr);
                if self.types.flags(*elem).has(TypeFlags::NEEDS_DROP) {
                    self.emit_drop_at_ptr(pv, *elem);
                }
                self.emit(InstKind::ConstUnit, TypeInterner::UNIT)
            }
            HirExprKind::PtrStore { ptr, value, .. } => {
                let pv = self.lower_expr(ptr);
                let vv = self.lower_expr(value);
                self.emit(InstKind::StorePtr(pv, vv), TypeInterner::UNIT)
            }
            HirExprKind::AddrOf { local, .. } => {
                self.emit(InstKind::LocalAddr(*local), e.ty)
            }
            HirExprKind::PtrAdd { ptr, elem, offset } => {
                let pv = self.lower_expr(ptr);
                let ov = self.lower_expr(offset);
                let off_i64 = if offset.ty == TypeInterner::I64
                    || offset.ty == TypeInterner::ISIZE
                    || offset.ty == TypeInterner::U64
                    || offset.ty == TypeInterner::USIZE
                {
                    ov
                } else if self.types.is_signed_int(offset.ty) {
                    self.emit(InstKind::SExt(ov), TypeInterner::I64)
                } else {
                    self.emit(InstKind::ZExt(ov), TypeInterner::I64)
                };
                self.emit(InstKind::PtrAdd(pv, *elem, off_i64), e.ty)
            }
            HirExprKind::PtrIsNull { ptr } => {
                let pv = self.lower_expr(ptr);
                let addr = self.emit(InstKind::PtrToInt(pv), TypeInterner::USIZE);
                let zero = self.emit(InstKind::ConstInt(0), TypeInterner::USIZE);
                self.emit(InstKind::ICmp(IntCmp::Eq, addr, zero), TypeInterner::BOOL)
            }
            HirExprKind::EnumLit { enum_id, variant_idx, fields } => {
                let vals: Vec<ValueId> = fields.iter().map(|f| self.lower_expr(f)).collect();
                self.emit(InstKind::MakeEnum { enum_id: *enum_id, variant_idx: *variant_idx, fields: vals }, e.ty)
            }
            HirExprKind::Match { scrutinee, arms } => {
                let sv = self.lower_expr(scrutinee);
                let sty = scrutinee.ty;
                let mut scrut_temp_info: Option<(LocalId, LocalId)> = None;
                if !matches!(scrutinee.kind, HirExprKind::Local(_))
                    && self.types.flags(sty).has(TypeFlags::NEEDS_DROP)
                {
                    let tlid = LocalId(self.f.locals.len() as u32);
                    self.f.locals.push(AirLocal { id: tlid, ty: sty, is_inout_ptr: false });
                    let tfid = LocalId(self.f.locals.len() as u32);
                    self.f.locals.push(AirLocal { id: tfid, ty: TypeInterner::BOOL, is_inout_ptr: false });
                    self.emit(InstKind::StoreLocal(tlid, sv), TypeInterner::UNIT);
                    let tv = self.emit(InstKind::ConstBool(true), TypeInterner::BOOL);
                    self.emit(InstKind::StoreLocal(tfid, tv), TypeInterner::UNIT);
                    scrut_temp_info = Some((tlid, tfid));
                }
                let produces_val = !matches!(
                    self.types.kind(e.ty),
                    TypeKind::Unit | TypeKind::Never | TypeKind::Error
                );
                let res_local = produces_val.then(|| {
                    let lid = LocalId(self.f.locals.len() as u32);
                    self.f.locals.push(AirLocal {
                        id: lid,
                        ty: e.ty,
                        is_inout_ptr: false,
                    });
                    lid
                });
                let end_bb = self.new_block();
                let mut any_open = false;
                for arm in arms {
                    let body_bb = self.new_block();
                    let next_bb = self.new_block();
                    match &arm.pat {
                        HirPattern::Wildcard => {
                            self.set_term(self.cur_bb, Terminator::Jump(body_bb));
                        }
                        HirPattern::Bool(b) => {
                            let bv = self.emit(InstKind::ConstBool(*b), TypeInterner::BOOL);
                            let eq = self.emit(InstKind::ICmp(IntCmp::Eq, sv, bv), TypeInterner::BOOL);
                            self.set_term(self.cur_bb, Terminator::Branch { cond: eq, then_bb: body_bb, else_bb: next_bb });
                        }
                        HirPattern::Int(n) => {
                            let iv = self.emit(InstKind::ConstInt(*n as u64), sty);
                            let eq = self.emit(InstKind::ICmp(IntCmp::Eq, sv, iv), TypeInterner::BOOL);
                            self.set_term(self.cur_bb, Terminator::Branch { cond: eq, then_bb: body_bb, else_bb: next_bb });
                        }
                        HirPattern::Variant { enum_id, variant_idx, .. } => {
                            let tag = self.emit(InstKind::ExtractEnumTag { val: sv, enum_id: *enum_id }, TypeInterner::U32);
                            let tv = self.emit(InstKind::ConstInt(*variant_idx as u64), TypeInterner::U32);
                            let eq = self.emit(InstKind::ICmp(IntCmp::Eq, tag, tv), TypeInterner::BOOL);
                            self.set_term(self.cur_bb, Terminator::Branch { cond: eq, then_bb: body_bb, else_bb: next_bb });
                        }
                    }
                    self.cur_bb = body_bb;
                    let arm_scope_depth = self.drop_scope_stack.len();
                    self.drop_scope_stack.push(Vec::new());
                    if let Some((tlid, tfid)) = scrut_temp_info {
                        self.drop_scope_stack.last_mut().unwrap().push((tlid, sty, tfid));
                    }
                    if let HirPattern::Variant { enum_id, variant_idx, bindings } = &arm.pat {
                        let any_drop_binding = bindings.iter().any(|bopt| {
                            bopt.is_some_and(|lid| {
                                self.types.flags(self.f.locals[lid.0 as usize].ty).has(TypeFlags::NEEDS_DROP)
                            })
                        });
                        // If this arm moves any owning payload out of a local or temporary scrutinee,
                        // disarm the scrutinee's drop flag BEFORE the arm runs so neither
                        // arm exit nor early return/break/continue can double-free it, and
                        // take ownership of any remaining unbound Drop fields in this arm.
                        let scrut_drop_flag = if any_drop_binding {
                            if let Some((_, tfid)) = scrut_temp_info {
                                Some(tfid)
                            } else if let HirExprKind::Local(slid) = scrutinee.kind {
                                self.drop_flags.get(slid.0 as usize).copied().flatten()
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        if let Some(sfid) = scrut_drop_flag {
                            let fv_false = self.emit(InstKind::ConstBool(false), TypeInterner::BOOL);
                            self.emit(InstKind::StoreLocal(sfid, fv_false), TypeInterner::UNIT);
                        }
                        let vfields = self.enums[enum_id.0 as usize].variants[*variant_idx as usize].fields.clone();
                        for (fi, bopt) in bindings.iter().enumerate() {
                            if let Some(lid) = bopt {
                                let lty = self.f.locals[lid.0 as usize].ty;
                                let fv = self.emit(
                                    InstKind::ExtractEnumField {
                                        val: sv,
                                        enum_id: *enum_id,
                                        variant_idx: *variant_idx,
                                        field_idx: fi,
                                    },
                                    lty,
                                );
                                self.emit(InstKind::StoreLocal(*lid, fv), TypeInterner::UNIT);
                                if let Some(fid) = self.drop_flags.get(lid.0 as usize).copied().flatten() {
                                    let tv = self.emit(InstKind::ConstBool(true), TypeInterner::BOOL);
                                    self.emit(InstKind::StoreLocal(fid, tv), TypeInterner::UNIT);
                                    if !self.drop_registered[lid.0 as usize] {
                                        self.drop_scope_stack.last_mut().unwrap().push((*lid, lty, fid));
                                        self.drop_registered[lid.0 as usize] = true;
                                    }
                                }
                            } else if scrut_drop_flag.is_some() {
                                if let Some(&fty) = vfields.get(fi) {
                                    if self.types.flags(fty).has(TypeFlags::NEEDS_DROP) {
                                        let ulid = LocalId(self.f.locals.len() as u32);
                                        self.f.locals.push(AirLocal { id: ulid, ty: fty, is_inout_ptr: false });
                                        let ufid = LocalId(self.f.locals.len() as u32);
                                        self.f.locals.push(AirLocal { id: ufid, ty: TypeInterner::BOOL, is_inout_ptr: false });
                                        let fv = self.emit(
                                            InstKind::ExtractEnumField {
                                                val: sv,
                                                enum_id: *enum_id,
                                                variant_idx: *variant_idx,
                                                field_idx: fi,
                                            },
                                            fty,
                                        );
                                        self.emit(InstKind::StoreLocal(ulid, fv), TypeInterner::UNIT);
                                        let tv = self.emit(InstKind::ConstBool(true), TypeInterner::BOOL);
                                        self.emit(InstKind::StoreLocal(ufid, tv), TypeInterner::UNIT);
                                        self.drop_scope_stack.last_mut().unwrap().push((ulid, fty, ufid));
                                    }
                                }
                            }
                        }
                    }
                    let arm_val = self.lower_block(&arm.body);
                    if !self.is_terminated(self.cur_bb) {
                        if let (Some(rl), Some(av)) = (res_local, arm_val) {
                            self.emit(InstKind::StoreLocal(rl, av), TypeInterner::UNIT);
                        }
                        self.emit_drops_down_to(arm_scope_depth, true);
                        any_open = true;
                        self.set_term(self.cur_bb, Terminator::Jump(end_bb));
                    }
                    self.drop_scope_stack.pop();
                    self.cur_bb = next_bb;
                }
                if !self.is_terminated(self.cur_bb) {
                    self.set_term(self.cur_bb, Terminator::Trap);
                }
                self.cur_bb = end_bb;
                if !any_open {
                    self.set_term(end_bb, Terminator::Unreachable);
                    self.emit(InstKind::ConstUnit, TypeInterner::UNIT)
                } else if let Some(rl) = res_local {
                    self.emit(InstKind::LoadLocal(rl), e.ty)
                } else {
                    self.emit(InstKind::ConstUnit, TypeInterner::UNIT)
                }
            }
            HirExprKind::Print { args, newline } => {
                let vals: Vec<ValueId> = args.iter().map(|a| self.lower_expr(a)).collect();
                self.emit(InstKind::Print { args: vals, newline: *newline }, TypeInterner::UNIT)
            }
            HirExprKind::Unary { op, expr } => {
                let v = self.lower_expr(expr);
                match op {
                    UnaryOp::Neg => {
                        if self.types.is_float(e.ty) {
                            self.emit(InstKind::FNeg(v), e.ty)
                        } else {
                            self.emit(InstKind::Neg(v), e.ty)
                        }
                    }
                    UnaryOp::Not => self.emit(InstKind::Not(v), e.ty),
                    UnaryOp::Move => {
                        if let HirExprKind::Local(lid) = expr.kind {
                            if let Some(fid) = self.drop_flags.get(lid.0 as usize).copied().flatten() {
                                let fv = self.emit(InstKind::ConstBool(false), TypeInterner::BOOL);
                                self.emit(InstKind::StoreLocal(fid, fv), TypeInterner::UNIT);
                            }
                        }
                        v
                    }
                    UnaryOp::Deref => unreachable!("UnaryOp::Deref lowers to HirExprKind::PtrDeref"),
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                if matches!(op, BinOp::And | BinOp::Or) {
                    let res_local = LocalId(self.f.locals.len() as u32);
                    self.f.locals.push(AirLocal {
                        id: res_local,
                        ty: TypeInterner::BOOL,
                        is_inout_ptr: false,
                    });
                    let lv = self.lower_expr(lhs);
                    let rhs_bb = self.new_block();
                    let short_bb = self.new_block();
                    let merge_bb = self.new_block();
                    if *op == BinOp::And {
                        self.set_term(self.cur_bb, Terminator::Branch { cond: lv, then_bb: rhs_bb, else_bb: short_bb });
                    } else {
                        self.set_term(self.cur_bb, Terminator::Branch { cond: lv, then_bb: short_bb, else_bb: rhs_bb });
                    }
                    self.cur_bb = short_bb;
                    let sv = self.emit(InstKind::ConstBool(*op == BinOp::Or), TypeInterner::BOOL);
                    self.emit(InstKind::StoreLocal(res_local, sv), TypeInterner::UNIT);
                    self.set_term(self.cur_bb, Terminator::Jump(merge_bb));
                    self.cur_bb = rhs_bb;
                    let rv = self.lower_expr(rhs);
                    if !self.is_terminated(self.cur_bb) {
                        self.emit(InstKind::StoreLocal(res_local, rv), TypeInterner::UNIT);
                        self.set_term(self.cur_bb, Terminator::Jump(merge_bb));
                    }
                    self.cur_bb = merge_bb;
                    return self.emit(InstKind::LoadLocal(res_local), TypeInterner::BOOL);
                }

                let lv = self.lower_expr(lhs);
                let rv = self.lower_expr(rhs);
                let is_fp = self.types.is_float(lhs.ty);
                let is_signed = self.types.is_signed_int(lhs.ty);
                match op {
                    BinOp::Add if is_fp => self.emit(InstKind::FAdd(lv, rv), e.ty),
                    BinOp::Sub if is_fp => self.emit(InstKind::FSub(lv, rv), e.ty),
                    BinOp::Mul if is_fp => self.emit(InstKind::FMul(lv, rv), e.ty),
                    BinOp::Div if is_fp => self.emit(InstKind::FDiv(lv, rv), e.ty),
                    BinOp::Add => self.emit(InstKind::Add(lv, rv, self.overflow), e.ty),
                    BinOp::Sub => self.emit(InstKind::Sub(lv, rv, self.overflow), e.ty),
                    BinOp::Mul => self.emit(InstKind::Mul(lv, rv, self.overflow), e.ty),
                    BinOp::Div | BinOp::Rem => {
                        let zero = self.emit(InstKind::ConstInt(0), lhs.ty);
                        let is_zero = self.emit(InstKind::ICmp(IntCmp::Eq, rv, zero), TypeInterner::BOOL);
                        let trap_bb = self.new_block();
                        let ok_bb = self.new_block();
                        self.set_term(self.cur_bb, Terminator::Branch { cond: is_zero, then_bb: trap_bb, else_bb: ok_bb });
                        self.cur_bb = trap_bb;
                        self.set_term(self.cur_bb, Terminator::Trap);
                        self.cur_bb = ok_bb;
                        if is_signed && self.overflow == OverflowMode::Trap {
                            let bits = int_bits(self.types.kind(lhs.ty));
                            let min_bits: u64 = if bits > 0 { 1u64 << (bits - 1) } else { 0 };
                            let min_v = self.emit(InstKind::ConstInt(min_bits), lhs.ty);
                            let neg1 = self.emit(InstKind::ConstInt(u64::MAX), lhs.ty);
                            let is_min = self.emit(InstKind::ICmp(IntCmp::Eq, lv, min_v), TypeInterner::BOOL);
                            let is_neg1 = self.emit(InstKind::ICmp(IntCmp::Eq, rv, neg1), TypeInterner::BOOL);
                            let is_ovf = self.emit(InstKind::BitAnd(is_min, is_neg1), TypeInterner::BOOL);
                            let ovf_trap = self.new_block();
                            let ovf_ok = self.new_block();
                            self.set_term(self.cur_bb, Terminator::Branch { cond: is_ovf, then_bb: ovf_trap, else_bb: ovf_ok });
                            self.cur_bb = ovf_trap;
                            self.set_term(self.cur_bb, Terminator::Trap);
                            self.cur_bb = ovf_ok;
                        }
                        match (op, is_signed) {
                            (BinOp::Div, true) => self.emit(InstKind::SDiv(lv, rv), e.ty),
                            (BinOp::Div, false) => self.emit(InstKind::UDiv(lv, rv), e.ty),
                            (BinOp::Rem, true) => self.emit(InstKind::SRem(lv, rv), e.ty),
                            (BinOp::Rem, false) => self.emit(InstKind::URem(lv, rv), e.ty),
                            _ => unreachable!(),
                        }
                    }
                    BinOp::BitAnd => self.emit(InstKind::BitAnd(lv, rv), e.ty),
                    BinOp::BitOr => self.emit(InstKind::BitOr(lv, rv), e.ty),
                    BinOp::BitXor => self.emit(InstKind::BitXor(lv, rv), e.ty),
                    BinOp::Shl => self.emit(InstKind::Shl(lv, rv, self.overflow), e.ty),
                    BinOp::Shr if is_signed => self.emit(InstKind::AShr(lv, rv, self.overflow), e.ty),
                    BinOp::Shr => self.emit(InstKind::LShr(lv, rv, self.overflow), e.ty),
                    BinOp::Eq if is_fp => self.emit(InstKind::FCmp(FloatCmp::Eq, lv, rv), e.ty),
                    BinOp::Ne if is_fp => self.emit(InstKind::FCmp(FloatCmp::Ne, lv, rv), e.ty),
                    BinOp::Lt if is_fp => self.emit(InstKind::FCmp(FloatCmp::Lt, lv, rv), e.ty),
                    BinOp::Le if is_fp => self.emit(InstKind::FCmp(FloatCmp::Le, lv, rv), e.ty),
                    BinOp::Gt if is_fp => self.emit(InstKind::FCmp(FloatCmp::Gt, lv, rv), e.ty),
                    BinOp::Ge if is_fp => self.emit(InstKind::FCmp(FloatCmp::Ge, lv, rv), e.ty),
                    BinOp::Eq => self.emit(InstKind::ICmp(IntCmp::Eq, lv, rv), e.ty),
                    BinOp::Ne => self.emit(InstKind::ICmp(IntCmp::Ne, lv, rv), e.ty),
                    BinOp::Lt if is_signed => self.emit(InstKind::ICmp(IntCmp::SLt, lv, rv), e.ty),
                    BinOp::Le if is_signed => self.emit(InstKind::ICmp(IntCmp::SLe, lv, rv), e.ty),
                    BinOp::Gt if is_signed => self.emit(InstKind::ICmp(IntCmp::SGt, lv, rv), e.ty),
                    BinOp::Ge if is_signed => self.emit(InstKind::ICmp(IntCmp::SGe, lv, rv), e.ty),
                    BinOp::Lt => self.emit(InstKind::ICmp(IntCmp::ULt, lv, rv), e.ty),
                    BinOp::Le => self.emit(InstKind::ICmp(IntCmp::ULe, lv, rv), e.ty),
                    BinOp::Gt => self.emit(InstKind::ICmp(IntCmp::UGt, lv, rv), e.ty),
                    BinOp::Ge => self.emit(InstKind::ICmp(IntCmp::UGe, lv, rv), e.ty),
                    BinOp::And | BinOp::Or => unreachable!(),
                }
            }
            HirExprKind::WrappingBinary { op, lhs, rhs } => {
                let lv = self.lower_expr(lhs);
                let rv = self.lower_expr(rhs);
                let is_signed = self.types.is_signed_int(lhs.ty);
                match op {
                    BinOp::Add => self.emit(InstKind::Add(lv, rv, OverflowMode::Wrap), e.ty),
                    BinOp::Sub => self.emit(InstKind::Sub(lv, rv, OverflowMode::Wrap), e.ty),
                    BinOp::Mul => self.emit(InstKind::Mul(lv, rv, OverflowMode::Wrap), e.ty),
                    BinOp::Shl => self.emit(InstKind::Shl(lv, rv, OverflowMode::Wrap), e.ty),
                    BinOp::Shr if is_signed => self.emit(InstKind::AShr(lv, rv, OverflowMode::Wrap), e.ty),
                    BinOp::Shr => self.emit(InstKind::LShr(lv, rv, OverflowMode::Wrap), e.ty),
                    _ => unreachable!("WrappingBinary only constructed for add/sub/mul/shl/shr"),
                }
            }
            HirExprKind::Cast { expr, to } => {
                let v = self.lower_expr(expr);
                let from = expr.ty;
                if from == *to {
                    return v;
                }
                if self.types.is_int(from) && self.types.is_int(*to) {
                    let fb = int_bits(self.types.kind(from));
                    let tb = int_bits(self.types.kind(*to));
                    if tb < fb {
                        self.emit(InstKind::Trunc(v), *to)
                    } else if tb > fb {
                        if self.types.is_signed_int(from) {
                            self.emit(InstKind::SExt(v), *to)
                        } else {
                            self.emit(InstKind::ZExt(v), *to)
                        }
                    } else {
                        v
                    }
                } else if from == TypeInterner::BOOL && self.types.is_int(*to) {
                    self.emit(InstKind::ZExt(v), *to)
                } else if from == TypeInterner::CHAR && self.types.is_int(*to) {
                    let tb = int_bits(self.types.kind(*to));
                    if tb < 32 {
                        self.emit(InstKind::Trunc(v), *to)
                    } else if tb > 32 {
                        self.emit(InstKind::ZExt(v), *to)
                    } else {
                        v
                    }
                } else if self.types.is_int(from) && *to == TypeInterner::CHAR {
                    let fb = int_bits(self.types.kind(from));
                    if fb > 32 {
                        self.emit(InstKind::Trunc(v), *to)
                    } else if fb < 32 {
                        self.emit(InstKind::ZExt(v), *to)
                    } else {
                        v
                    }
                } else if self.types.is_int(from) && self.types.is_float(*to) {
                    self.emit(InstKind::IntToFloat(v, self.types.is_signed_int(from)), *to)
                } else if self.types.is_float(from) && self.types.is_int(*to) {
                    self.emit(InstKind::FloatToInt(v, self.types.is_signed_int(*to)), *to)
                } else if self.types.is_float(from) && self.types.is_float(*to) {
                    self.emit(InstKind::FloatCast(v), *to)
                } else if matches!(self.types.kind(from), TypeKind::RawPtr { .. })
                    && matches!(self.types.kind(*to), TypeKind::RawPtr { .. })
                {
                    v
                } else if matches!(self.types.kind(from), TypeKind::RawPtr { .. })
                    && self.types.is_int(*to)
                {
                    let as_u64 = self.emit(InstKind::PtrToInt(v), TypeInterner::USIZE);
                    if int_bits(self.types.kind(*to)) < 64 {
                        self.emit(InstKind::Trunc(as_u64), *to)
                    } else {
                        as_u64
                    }
                } else if self.types.is_int(from)
                    && matches!(self.types.kind(*to), TypeKind::RawPtr { .. })
                {
                    let as_u64 = if int_bits(self.types.kind(from)) < 64 {
                        if self.types.is_signed_int(from) {
                            self.emit(InstKind::SExt(v), TypeInterner::USIZE)
                        } else {
                            self.emit(InstKind::ZExt(v), TypeInterner::USIZE)
                        }
                    } else {
                        v
                    };
                    self.emit(InstKind::IntToPtr(as_u64), *to)
                } else {
                    v
                }
            }
            HirExprKind::Call { callee, args } => {
                let mut arg_vals = Vec::with_capacity(args.len());
                for a in args {
                    if a.mode == ParamMode::Inout {
                        let mut cur = &a.expr;
                        let mut path: Vec<(StructId, usize, TypeId)> = Vec::new();
                        let base_local = loop {
                            match &cur.kind {
                                HirExprKind::Local(lid) => break Some(*lid),
                                HirExprKind::Field { base, struct_id, field_idx } => {
                                    path.push((*struct_id, *field_idx, cur.ty));
                                    cur = base;
                                }
                                _ => break None,
                            }
                        };
                        if let Some(lid) = base_local {
                            let mut ptr = self.emit(InstKind::LocalAddr(lid), cur.ty);
                            for (sid, fidx, fty) in path.into_iter().rev() {
                                ptr = self.emit(InstKind::FieldAddr(ptr, sid, fidx), fty);
                            }
                            arg_vals.push(ptr);
                        } else {
                            arg_vals.push(self.lower_expr(&a.expr));
                        }
                    } else {
                        arg_vals.push(self.lower_expr(&a.expr));
                    }
                }
                let mut temp_drops: Vec<(LocalId, TypeId)> = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    if a.mode == ParamMode::Let
                        && self.types.flags(a.expr.ty).has(TypeFlags::NEEDS_DROP)
                        && !matches!(
                            a.expr.kind,
                            HirExprKind::Local(_)
                                | HirExprKind::Field { .. }
                                | HirExprKind::Index { .. }
                                | HirExprKind::Unary { op: UnaryOp::Move, .. }
                        )
                    {
                        let lid = LocalId(self.f.locals.len() as u32);
                        self.f.locals.push(AirLocal {
                            id: lid,
                            ty: a.expr.ty,
                            is_inout_ptr: false,
                        });
                        let val = arg_vals[i];
                        self.emit(InstKind::StoreLocal(lid, val), TypeInterner::UNIT);
                        arg_vals[i] = self.emit(InstKind::LoadLocal(lid), a.expr.ty);
                        temp_drops.push((lid, a.expr.ty));
                    }
                }
                let res = self.emit(InstKind::Call(*callee, arg_vals), e.ty);
                for (lid, ty) in temp_drops.into_iter().rev() {
                    let ptr = self.emit(InstKind::LocalAddr(lid), ty);
                    self.emit_drop_at_ptr(ptr, ty);
                }
                res
            }
            HirExprKind::If {
                cond,
                then_block,
                else_block,
            } => {
                let cv = self.lower_expr(cond);
                let then_bb = self.new_block();
                let else_bb = self.new_block();
                let merge_bb = self.new_block();
                let has_val = e.ty != TypeInterner::UNIT && e.ty != TypeInterner::NEVER;
                let res_local = has_val.then(|| {
                    let lid = LocalId(self.f.locals.len() as u32);
                    self.f.locals.push(AirLocal { id: lid, ty: e.ty, is_inout_ptr: false });
                    lid
                });
                self.set_term(self.cur_bb, Terminator::Branch { cond: cv, then_bb, else_bb });

                self.cur_bb = then_bb;
                let tv = self.lower_block(then_block);
                let then_open = !self.is_terminated(self.cur_bb);
                if then_open {
                    if let (Some(rl), Some(v)) = (res_local, tv) {
                        self.emit(InstKind::StoreLocal(rl, v), TypeInterner::UNIT);
                    }
                    self.set_term(self.cur_bb, Terminator::Jump(merge_bb));
                }

                self.cur_bb = else_bb;
                let else_open = if let Some(eb) = else_block {
                    let ev = self.lower_block(eb);
                    let open = !self.is_terminated(self.cur_bb);
                    if open {
                        if let (Some(rl), Some(v)) = (res_local, ev) {
                            self.emit(InstKind::StoreLocal(rl, v), TypeInterner::UNIT);
                        }
                        self.set_term(self.cur_bb, Terminator::Jump(merge_bb));
                    }
                    open
                } else {
                    self.set_term(self.cur_bb, Terminator::Jump(merge_bb));
                    true
                };

                self.cur_bb = merge_bb;
                if !then_open && !else_open {
                    self.set_term(merge_bb, Terminator::Unreachable);
                    return self.emit(InstKind::ConstUnit, TypeInterner::UNIT);
                }
                if let Some(rl) = res_local {
                    self.emit(InstKind::LoadLocal(rl), e.ty)
                } else {
                    self.emit(InstKind::ConstUnit, TypeInterner::UNIT)
                }
            }
            HirExprKind::While { cond, body } => {
                let cond_bb = self.new_block();
                let body_bb = self.new_block();
                let exit_bb = self.new_block();
                self.set_term(self.cur_bb, Terminator::Jump(cond_bb));
                self.cur_bb = cond_bb;
                let cv = self.lower_expr(cond);
                self.set_term(self.cur_bb, Terminator::Branch { cond: cv, then_bb: body_bb, else_bb: exit_bb });
                self.loop_stack.push((cond_bb, exit_bb));
                self.loop_scope_depth.push(self.drop_scope_stack.len());
                self.cur_bb = body_bb;
                let _ = self.lower_block(body);
                if !self.is_terminated(self.cur_bb) {
                    self.set_term(self.cur_bb, Terminator::Jump(cond_bb));
                }
                self.loop_scope_depth.pop();
                self.loop_stack.pop();
                self.cur_bb = exit_bb;
                self.emit(InstKind::ConstUnit, TypeInterner::UNIT)
            }
            HirExprKind::ForLoop { cond, step, body } => {
                let cond_bb = self.new_block();
                let body_bb = self.new_block();
                let step_bb = self.new_block();
                let exit_bb = self.new_block();
                self.set_term(self.cur_bb, Terminator::Jump(cond_bb));
                self.cur_bb = cond_bb;
                let cv = self.lower_expr(cond);
                self.set_term(self.cur_bb, Terminator::Branch { cond: cv, then_bb: body_bb, else_bb: exit_bb });
                self.loop_stack.push((step_bb, exit_bb));
                self.loop_scope_depth.push(self.drop_scope_stack.len());
                self.cur_bb = body_bb;
                let _ = self.lower_block(body);
                if !self.is_terminated(self.cur_bb) {
                    self.set_term(self.cur_bb, Terminator::Jump(step_bb));
                }
                self.loop_scope_depth.pop();
                self.loop_stack.pop();
                self.cur_bb = step_bb;
                self.lower_stmt(step);
                if !self.is_terminated(self.cur_bb) {
                    self.set_term(self.cur_bb, Terminator::Jump(cond_bb));
                }
                self.cur_bb = exit_bb;
                self.emit(InstKind::ConstUnit, TypeInterner::UNIT)
            }
            HirExprKind::Loop { body } => {
                let body_bb = self.new_block();
                let exit_bb = self.new_block();
                self.set_term(self.cur_bb, Terminator::Jump(body_bb));
                self.loop_stack.push((body_bb, exit_bb));
                self.loop_scope_depth.push(self.drop_scope_stack.len());
                self.cur_bb = body_bb;
                let _ = self.lower_block(body);
                if !self.is_terminated(self.cur_bb) {
                    self.set_term(self.cur_bb, Terminator::Jump(body_bb));
                }
                self.loop_scope_depth.pop();
                self.loop_stack.pop();
                self.cur_bb = exit_bb;
                self.emit(InstKind::ConstUnit, TypeInterner::UNIT)
            }
            HirExprKind::Unsafe { body } | HirExprKind::Block(body) => self
                .lower_block(body)
                .unwrap_or_else(|| self.emit(InstKind::ConstUnit, TypeInterner::UNIT)),
            HirExprKind::Error => self.emit(InstKind::ConstUnit, TypeInterner::UNIT),
        }
    }
}

pub fn int_bits(k: &TypeKind) -> u32 {
    match k {
        TypeKind::I8 | TypeKind::U8 => 8,
        TypeKind::I16 | TypeKind::U16 => 16,
        TypeKind::I32 | TypeKind::U32 => 32,
        TypeKind::I64 | TypeKind::U64 | TypeKind::ISize | TypeKind::USize => 64,
        _ => 0,
    }
}
