#![deny(unsafe_code)]

//! Semantic analysis: type interning, structs (`#[repr(C)]`/`#[repr(artha)]`),
//! layout cache, cycle detection, two-pass resolution, local bidirectional type
//! checking (`i32` default, ADR-007), HIR, and MVS Option B checks (ADR-006).

pub mod layout;
pub mod mono;
mod modules;
mod prelude;

use artha_syntax::ast::*;
use artha_syntax::{DiagSink, FileId, Interner, Span, Symbol};
use layout::LayoutCache;
use std::collections::{HashMap, HashSet};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct StructId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct EnumId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct FuncId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct LocalId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ParamMode {
    Let,
    Inout,
    Sink,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct TypeFlags(pub u8);

impl TypeFlags {
    pub const IS_COPY: u8 = 1 << 0;
    pub const IS_NON_ESCAPING: u8 = 1 << 1;
    pub const NEEDS_DROP: u8 = 1 << 2;
    pub const CONTAINS_UNSAFE_CELL: u8 = 1 << 3;
    pub const IS_ZST: u8 = 1 << 4;
    pub const IS_SEND: u8 = 1 << 5;

    pub const fn has(self, bit: u8) -> bool {
        (self.0 & bit) != 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TypeKind {
    Unit,
    Never,
    Bool,
    Char,
    I8,
    I16,
    I32,
    I64,
    ISize,
    U8,
    U16,
    U32,
    U64,
    USize,
    F32,
    F64,
    RawPtr { mutable: bool, inner: TypeId },
    Array { elem: TypeId, len: u64 },
    GrowArray { elem: TypeId },
    Slice { elem: TypeId, mutable: bool },
    Struct(StructId),
    Enum(EnumId),
    Error,
}

#[derive(Clone, Debug)]
pub struct FieldDef {
    pub is_pub: bool,
    pub name: Symbol,
    pub name_str: String,
    pub ty: TypeId,
    /// ADR-017 §10: default value used when a field is omitted from a named
    /// struct-literal initializer (e.g. `int health = 100`).
    pub default: Option<ExprId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct VariantDef {
    pub name: Symbol,
    pub name_str: String,
    pub fields: Vec<TypeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct EnumDef {
    pub id: EnumId,
    pub is_pub: bool,
    pub file: FileId,
    pub name: Symbol,
    pub name_str: String,
    pub variants: Vec<VariantDef>,
    pub drop_fn: Option<FuncId>,
    pub ty_id: TypeId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct StructDef {
    pub id: StructId,
    pub is_pub: bool,
    pub file: FileId,
    pub name: Symbol,
    pub name_str: String,
    pub repr: ReprKind,
    pub unsafe_send: bool,
    pub fields: Vec<FieldDef>,
    pub drop_fn: Option<FuncId>,
    pub ty_id: TypeId,
    pub span: Span,
}

pub struct TypeInterner {
    kinds: Vec<TypeKind>,
    flags: Vec<TypeFlags>,
    map: HashMap<TypeKind, TypeId>,
    string: Option<TypeId>,
    grow_arrays: HashMap<TypeId, (TypeId, String)>,
}

impl TypeInterner {
    pub const UNIT: TypeId = TypeId(0);
    pub const NEVER: TypeId = TypeId(1);
    pub const BOOL: TypeId = TypeId(2);
    pub const CHAR: TypeId = TypeId(3);
    pub const I8: TypeId = TypeId(4);
    pub const I16: TypeId = TypeId(5);
    pub const I32: TypeId = TypeId(6);
    pub const I64: TypeId = TypeId(7);
    pub const ISIZE: TypeId = TypeId(8);
    pub const U8: TypeId = TypeId(9);
    pub const U16: TypeId = TypeId(10);
    pub const U32: TypeId = TypeId(11);
    pub const U64: TypeId = TypeId(12);
    pub const USIZE: TypeId = TypeId(13);
    pub const F32: TypeId = TypeId(14);
    pub const F64: TypeId = TypeId(15);
    pub const ERROR: TypeId = TypeId(16);

    pub fn new() -> Self {
        let mut ti = TypeInterner {
            kinds: Vec::new(),
            flags: Vec::new(),
            map: HashMap::new(),
            string: None,
            grow_arrays: HashMap::new(),
        };
        let copy = TypeFlags(TypeFlags::IS_COPY | TypeFlags::IS_SEND);
        let zst_copy = TypeFlags(TypeFlags::IS_COPY | TypeFlags::IS_ZST | TypeFlags::IS_SEND);
        for (k, f) in [
            (TypeKind::Unit, zst_copy),
            (TypeKind::Never, zst_copy),
            (TypeKind::Bool, copy),
            (TypeKind::Char, copy),
            (TypeKind::I8, copy),
            (TypeKind::I16, copy),
            (TypeKind::I32, copy),
            (TypeKind::I64, copy),
            (TypeKind::ISize, copy),
            (TypeKind::U8, copy),
            (TypeKind::U16, copy),
            (TypeKind::U32, copy),
            (TypeKind::U64, copy),
            (TypeKind::USize, copy),
            (TypeKind::F32, copy),
            (TypeKind::F64, copy),
            (TypeKind::Error, copy),
        ] {
            let id = TypeId(ti.kinds.len() as u32);
            ti.map.insert(k.clone(), id);
            ti.kinds.push(k);
            ti.flags.push(f);
        }
        ti
    }

    pub fn intern(&mut self, kind: TypeKind) -> TypeId {
        if let Some(&id) = self.map.get(&kind) {
            return id;
        }
        let f = match kind {
            TypeKind::RawPtr { .. } => TypeFlags(TypeFlags::IS_COPY),
            TypeKind::Array { elem, len } => {
                let mut fl = self.flags[elem.0 as usize].0;
                if len == 0 {
                    fl |= TypeFlags::IS_ZST;
                }
                TypeFlags(fl)
            }
            TypeKind::Slice { .. } => TypeFlags(TypeFlags::IS_COPY | TypeFlags::IS_NON_ESCAPING),
            // Growable arrays own heap storage (ADR-017 §9): never `Copy`, dropped explicitly.
            // They are `Send` iff their element type is `Send`.
            TypeKind::GrowArray { elem } => {
                let fl = if self.flags[elem.0 as usize].has(TypeFlags::IS_SEND) {
                    TypeFlags::IS_SEND
                } else {
                    0
                };
                TypeFlags(fl)
            }
            TypeKind::Struct(_) | TypeKind::Enum(_) => TypeFlags(TypeFlags::IS_COPY),
            _ => TypeFlags::default(),
        };
        let id = TypeId(self.kinds.len() as u32);
        self.map.insert(kind.clone(), id);
        self.kinds.push(kind);
        self.flags.push(f);
        id
    }

    pub fn set_flags(&mut self, id: TypeId, flags: TypeFlags) {
        self.flags[id.0 as usize] = flags;
    }

    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    pub fn kind(&self, id: TypeId) -> &TypeKind {
        &self.kinds[id.0 as usize]
    }

    pub fn flags(&self, id: TypeId) -> TypeFlags {
        self.flags[id.0 as usize]
    }

    pub fn is_int(&self, id: TypeId) -> bool {
        matches!(
            self.kind(id),
            TypeKind::I8
                | TypeKind::I16
                | TypeKind::I32
                | TypeKind::I64
                | TypeKind::ISize
                | TypeKind::U8
                | TypeKind::U16
                | TypeKind::U32
                | TypeKind::U64
                | TypeKind::USize
        )
    }

    pub fn is_signed_int(&self, id: TypeId) -> bool {
        matches!(
            self.kind(id),
            TypeKind::I8 | TypeKind::I16 | TypeKind::I32 | TypeKind::I64 | TypeKind::ISize
        )
    }

    pub fn is_unsigned_int(&self, id: TypeId) -> bool {
        self.is_int(id) && !self.is_signed_int(id)
    }

    pub fn is_float(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::F32 | TypeKind::F64)
    }

    pub fn grow_elem(&self, id: TypeId) -> Option<TypeId> {
        self.grow_arrays.get(&id).map(|(e, _)| *e)
    }

    pub fn grow_info(&self, id: TypeId) -> Option<(TypeId, &str)> {
        self.grow_arrays.get(&id).map(|(e, s)| (*e, s.as_str()))
    }

    pub fn is_grow(&self, id: TypeId) -> bool {
        self.grow_arrays.contains_key(&id)
    }

    pub fn by_name(&self, name: &str) -> Option<TypeId> {
        Some(match name {
            "()" => Self::UNIT,
            "bool" => Self::BOOL,
            "char" => Self::CHAR,
            "i8" => Self::I8,
            "i16" => Self::I16,
            "i32" => Self::I32,
            "i64" => Self::I64,
            "isize" => Self::ISIZE,
            "u8" => Self::U8,
            "u16" => Self::U16,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "usize" => Self::USIZE,
            "f32" => Self::F32,
            "f64" => Self::F64,
            // ADR-017 §2: default beginner-friendly aliases.
            "str" => self.string?,
            "int" => Self::I32,
            "uint" => Self::U32,
            "float" => Self::F64,
            _ => return None,
        })
    }

    pub fn display(&self, id: TypeId) -> String {
        match self.kind(id) {
            TypeKind::Unit => "()".into(),
            TypeKind::Never => "!".into(),
            TypeKind::Bool => "bool".into(),
            TypeKind::Char => "char".into(),
            TypeKind::I8 => "i8".into(),
            TypeKind::I16 => "i16".into(),
            TypeKind::I32 => "i32".into(),
            TypeKind::I64 => "i64".into(),
            TypeKind::ISize => "isize".into(),
            TypeKind::U8 => "u8".into(),
            TypeKind::U16 => "u16".into(),
            TypeKind::U32 => "u32".into(),
            TypeKind::U64 => "u64".into(),
            TypeKind::USize => "usize".into(),
            TypeKind::F32 => "f32".into(),
            TypeKind::F64 => "f64".into(),
            TypeKind::RawPtr { mutable: false, inner } => format!("*const {}", self.display(*inner)),
            TypeKind::RawPtr { mutable: true, inner } => format!("*mut {}", self.display(*inner)),
            TypeKind::Array { elem, len } => format!("[{}; {len}]", self.display(*elem)),
            TypeKind::GrowArray { elem } => format!("{}[]", self.display(*elem)),
            TypeKind::Slice { elem, mutable: false } => format!("Slice[{}]", self.display(*elem)),
            TypeKind::Slice { elem, mutable: true } => format!("MutSlice[{}]", self.display(*elem)),
            TypeKind::Struct(_) if Some(id) == self.string => "str".into(),
            TypeKind::Struct(_) if self.grow_arrays.contains_key(&id) => {
                format!("{}[]", self.display(self.grow_arrays[&id].0))
            }
            TypeKind::Struct(sid) => format!("struct#{}", sid.0),
            TypeKind::Enum(eid) => format!("enum#{}", eid.0),
            TypeKind::Error => "<error>".into(),
        }
    }
}

impl Default for TypeInterner {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug)]
pub struct HirParam {
    pub local: LocalId,
    pub mode: ParamMode,
    pub ty: TypeId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct HirLocal {
    pub id: LocalId,
    pub name: Symbol,
    pub ty: TypeId,
    pub mutable: bool,
    pub is_param_inout: bool,
    /// True if this local holds a non-escaping view derived from a local variable (ADR-006 E0411).
    pub derived_from_local: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct HirFn {
    pub id: FuncId,
    pub name: Symbol,
    pub name_str: String,
    pub is_pub: bool,
    pub is_extern_c: bool,
    pub no_mangle: bool,
    pub params: Vec<HirParam>,
    pub ret: TypeId,
    pub locals: Vec<HirLocal>,
    pub body: Option<HirBlock>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct HirBlock {
    pub stmts: Vec<HirStmt>,
    pub tail: Option<Box<HirExpr>>,
    pub ty: TypeId,
}

#[derive(Clone, Debug)]
pub enum HirStmt {
    Let {
        local: LocalId,
        init: HirExpr,
        span: Span,
    },
    Assign {
        local: LocalId,
        field_path: Vec<(StructId, usize)>,
        index: Option<HirExpr>,
        value: HirExpr,
        span: Span,
    },
    Expr(HirExpr),
    Return(Option<HirExpr>, Span),
    Break(Span),
    Continue(Span),
}

#[derive(Clone, Debug)]
pub struct HirCallArg {
    pub mode: ParamMode,
    pub expr: HirExpr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct HirExpr {
    pub kind: HirExprKind,
    pub ty: TypeId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum HirExprKind {
    IntLit(u128),
    FloatLit(f64),
    BoolLit(bool),
    CharLit(char),
    StrLit(Vec<u8>),
    UnitLit,
    Local(LocalId),
    StructLit {
        struct_id: StructId,
        /// Ordered by logical declaration field index.
        fields: Vec<HirExpr>,
    },
    Field {
        base: Box<HirExpr>,
        struct_id: StructId,
        field_idx: usize,
    },
    ArrayLit {
        elem: TypeId,
        elems: Vec<HirExpr>,
    },
    Index {
        base: Box<HirExpr>,
        elem: TypeId,
        len: u64,
        index: Box<HirExpr>,
    },
    SliceFromArray {
        local: LocalId,
        elem: TypeId,
        len: u64,
        mutable: bool,
    },
    SliceFromGrow {
        local: LocalId,
        struct_id: StructId,
        elem: TypeId,
        mutable: bool,
    },
    SliceFromStr {
        str_expr: Box<HirExpr>,
        struct_id: StructId,
    },
    SliceFromRawParts {
        ptr: Box<HirExpr>,
        len: Box<HirExpr>,
    },
    FnAddr {
        callee: FuncId,
    },
    SlicePtr {
        slice: Box<HirExpr>,
    },
    SliceLen {
        slice: Box<HirExpr>,
    },
    SliceIndex {
        slice: Box<HirExpr>,
        elem: TypeId,
        index: Box<HirExpr>,
    },
    SliceStore {
        slice_local: LocalId,
        elem: TypeId,
        index: Box<HirExpr>,
        value: Box<HirExpr>,
    },
    PtrDeref {
        ptr: Box<HirExpr>,
        elem: TypeId,
    },
    PtrRead {
        ptr: Box<HirExpr>,
        elem: TypeId,
    },
    DropInPlace {
        ptr: Box<HirExpr>,
        elem: TypeId,
    },
    PtrStore {
        ptr: Box<HirExpr>,
        elem: TypeId,
        value: Box<HirExpr>,
    },
    AddrOf {
        local: LocalId,
        mutable: bool,
    },
    PtrAdd {
        ptr: Box<HirExpr>,
        elem: TypeId,
        offset: Box<HirExpr>,
    },
    PtrIsNull {
        ptr: Box<HirExpr>,
    },
    EnumLit {
        enum_id: EnumId,
        variant_idx: u32,
        fields: Vec<HirExpr>,
    },
    Match {
        scrutinee: Box<HirExpr>,
        arms: Vec<HirMatchArm>,
    },
    Print {
        args: Vec<HirExpr>,
        newline: bool,
    },
    Unary {
        op: UnaryOp,
        expr: Box<HirExpr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<HirExpr>,
        rhs: Box<HirExpr>,
    },
    WrappingBinary {
        op: BinOp,
        lhs: Box<HirExpr>,
        rhs: Box<HirExpr>,
    },
    Cast {
        expr: Box<HirExpr>,
        to: TypeId,
    },
    Call {
        callee: FuncId,
        args: Vec<HirCallArg>,
    },
    If {
        cond: Box<HirExpr>,
        then_block: HirBlock,
        else_block: Option<HirBlock>,
    },
    While {
        cond: Box<HirExpr>,
        body: HirBlock,
    },
    ForLoop {
        cond: Box<HirExpr>,
        step: Box<HirStmt>,
        body: HirBlock,
    },
    Loop {
        body: HirBlock,
    },
    Unsafe {
        body: HirBlock,
    },
    Block(HirBlock),
    Error,
}

#[derive(Clone, Debug)]
pub enum HirPattern {
    Wildcard,
    Bool(bool),
    Int(i128),
    Variant {
        enum_id: EnumId,
        variant_idx: u32,
        bindings: Vec<Option<LocalId>>,
    },
}

#[derive(Clone, Debug)]
pub struct HirMatchArm {
    pub pat: HirPattern,
    pub body: HirBlock,
}

pub struct HirProgram {
    pub structs: Vec<StructDef>,
    pub enums: Vec<EnumDef>,
    pub fns: Vec<HirFn>,
    pub types: TypeInterner,
    pub layouts: LayoutCache,
    pub entry_fn: Option<FuncId>,
    /// Map from `extern "C"` function name to all declaring `FileId`s (for selective linking).
    pub extern_files: HashMap<String, Vec<artha_syntax::FileId>>,
    pub mono_raw: usize,
    pub mono_dedup: usize,
}

impl HirProgram {
    pub fn node_count(&self) -> usize {
        self.structs.len() + self.enums.len() + self.fns.iter().map(|f| f.locals.len() + 1).sum::<usize>()
    }
}

#[derive(Clone, Debug)]
struct FnSig {
    id: FuncId,
    is_pub: bool,
    file: FileId,
    is_extern_c: bool,
    params: Vec<(ParamMode, TypeId)>,
    ret: TypeId,
}

#[derive(Clone, Debug)]
enum ConstVal {
    Int(u128),
    Float(f64),
    Bool(bool),
    Char(char),
}

pub fn analyze(src_ast: &Ast, interner: &mut Interner, diags: &mut DiagSink) -> HirProgram {
    let mono = mono::monomorphize(src_ast, interner, diags);
    let temp_name = interner.intern("$temp");
    let ast = &mono.ast;
    let enum_base_names = &mono.enum_base_names;
    let mut types = TypeInterner::new();
    let mut mod_env = modules::ModuleEnv::from_ast(ast);
    let mut structs: Vec<StructDef> = Vec::with_capacity(ast.structs.len());

    // Pass 1a: register struct & enum names isolated per defining module (FileId).
    let mut enums: Vec<EnumDef> = Vec::with_capacity(ast.enums.len());
    for (idx, ed) in ast.enums.iter().enumerate() {
        let eid = EnumId(idx as u32);
        let key = (ed.span.file, ed.name);
        if mod_env.local_enums.contains_key(&key) || mod_env.local_structs.contains_key(&key) {
            diags.error("E0428", format!("duplicate type definition '{}'", interner.get(ed.name)), ed.span);
            continue;
        }
        let ty_id = types.intern(TypeKind::Enum(eid));
        mod_env.local_enums.insert(key, eid);
        if ed.is_pub {
            mod_env.pub_enums.insert(key, eid);
        }
        if mono.mono_types.contains(&ed.name) {
            mod_env.mono_enums.insert(ed.name, eid);
        }
        enums.push(EnumDef {
            id: eid,
            is_pub: ed.is_pub,
            file: ed.span.file,
            name: ed.name,
            name_str: interner.get(ed.name).to_owned(),
            variants: Vec::new(),
            drop_fn: None,
            ty_id,
            span: ed.span,
        });
    }

    let mut prelude_files: HashSet<FileId> = HashSet::new();
    for (idx, sd) in ast.structs.iter().enumerate() {
        let sid = StructId(idx as u32);
        let key = (sd.span.file, sd.name);
        if mod_env.local_structs.contains_key(&key) || mod_env.local_enums.contains_key(&key) {
            diags.error("E0428", format!("duplicate struct definition '{}'", interner.get(sd.name)), sd.span);
            continue;
        }
        let ty_id = types.intern(TypeKind::Struct(sid));
        let sname = interner.get(sd.name);
        if sname == "$Str" {
            types.string = Some(ty_id);
            prelude_files.insert(sd.span.file);
            mod_env.add_prelude_file(sd.span.file);
        } else if sname.starts_with("$Grow__") {
            prelude_files.insert(sd.span.file);
            mod_env.add_prelude_file(sd.span.file);
        }
        mod_env.local_structs.insert(key, sid);
        if sd.is_pub {
            mod_env.pub_structs.insert(key, sid);
        }
        if mono.mono_types.contains(&sd.name) {
            mod_env.mono_structs.insert(sd.name, sid);
        }
        structs.push(StructDef {
            id: sid,
            is_pub: sd.is_pub,
            file: sd.span.file,
            name: sd.name,
            name_str: interner.get(sd.name).to_owned(),
            repr: sd.repr,
            unsafe_send: sd.unsafe_send,
            fields: Vec::new(),
            drop_fn: None,
            ty_id,
            span: sd.span,
        });
    }

    // Pass 1a.5: resolve `type Name = Target` aliases per module (supporting chains, detecting cycles E0391).
    let alias_decls: HashMap<(FileId, Symbol), &TypeAliasDecl> = ast
        .type_aliases
        .iter()
        .map(|ta| ((ta.span.file, ta.name), ta))
        .collect();
    let mut alias_color: HashMap<(FileId, Symbol), u8> = HashMap::new();
    for ta in &ast.type_aliases {
        let key = (ta.span.file, ta.name);
        if alias_color.get(&key).copied().unwrap_or(0) == 0 {
            resolve_type_alias_rec(
                ta.span.file,
                ta.name,
                ast,
                &alias_decls,
                &mut alias_color,
                interner,
                &mut types,
                &mut mod_env,
                diags,
            );
        }
    }

    // Pass 1a.6: evaluate top-level `const` declarations isolated per module.
    for cd in &ast.consts {
        let mut cty = cd.ty.map(|tid| {
            resolve_type_ast(ast, tid, interner, &mut types, &mod_env, diags)
        });
        if let (Some(base), Some(ov)) = (cty, cd.width_override) {
            cty = Some(apply_width_override(&types, interner, diags, base, ov, cd.span));
        }
        if let Some((vty, cval)) = eval_const_expr(ast, cd.init, cty, &types, &mod_env, interner, diags) {
            let final_ty = cty.unwrap_or(vty);
            if final_ty != vty && final_ty != TypeInterner::ERROR && vty != TypeInterner::ERROR {
                diags.error(
                    "E0308",
                    format!("mismatched types in const '{}': expected {}, found {}", interner.get(cd.name), types.display(final_ty), types.display(vty)),
                    cd.span,
                );
            }
            let key = (cd.span.file, cd.name);
            if mod_env.local_consts.contains_key(&key) {
                diags.error("E0428", format!("duplicate const definition '{}'", interner.get(cd.name)), cd.span);
            } else {
                mod_env.local_consts.insert(key, (final_ty, cval.clone()));
                if cd.is_pub {
                    mod_env.pub_consts.insert(key, (final_ty, cval));
                }
            }
        } else {
            diags.error(
                "E0080",
                format!("const '{}' initializer must be a compile-time constant expression", interner.get(cd.name)),
                cd.span,
            );
        }
    }

    if diags.has_errors() {
        return HirProgram {
            structs, enums, fns: Vec::new(), types, layouts: LayoutCache::new(),
            entry_fn: None, extern_files: HashMap::new(), mono_raw: mono.raw_requests as usize, mono_dedup: mono.unique_insts as usize,
        };
    }

    // Pass 1b: resolve struct fields & enum variant payloads (enforcing ADR-006 E0410!).
    for (idx, sd) in ast.structs.iter().enumerate() {
        let Some(&sid) = mod_env.local_structs.get(&(sd.span.file, sd.name)) else { continue };
        if sid.0 as usize != idx { continue; }
        for &iface in &sd.interfaces {
            diags.error(
                "E0405",
                format!(
                    "cannot find interface '{}' in this scope (interfaces are not yet supported)",
                    interner.get(iface)
                ),
                sd.span,
            );
        }
        let mut seen = HashSet::new();
        let mut fields = Vec::with_capacity(sd.fields.len());
        for fd in &sd.fields {
            if !seen.insert(fd.name) {
                diags.error("E0124", format!("duplicate field '{}' in struct '{}'", interner.get(fd.name), interner.get(sd.name)), fd.span);
                continue;
            }
            let mut fty = resolve_type_ast(ast, fd.ty, interner, &mut types, &mod_env, diags);
            if let Some(ov) = fd.width_override {
                fty = apply_width_override(&types, interner, diags, fty, ov, fd.span);
            }
            if types.flags(fty).has(TypeFlags::IS_NON_ESCAPING) {
                diags.error(
                    "E0410",
                    format!("non-escaping view type {} cannot be stored in struct '{}' (ADR-006)", types.display(fty), interner.get(sd.name)),
                    fd.span,
                );
            }
            fields.push(FieldDef { is_pub: fd.is_pub, name: fd.name, name_str: interner.get(fd.name).to_owned(), ty: fty, default: fd.default, span: fd.span });
        }
        structs[sid.0 as usize].fields = fields;
        if let Some(suf) = structs[sid.0 as usize].name_str.strip_prefix("$Grow__").map(str::to_owned) {
            if let Some(f0) = structs[sid.0 as usize].fields.first() {
                if let TypeKind::RawPtr { inner: elem_ty, .. } = types.kind(f0.ty).clone() {
                    let st_ty = structs[sid.0 as usize].ty_id;
                    types.grow_arrays.insert(st_ty, (elem_ty, suf));
                }
            }
        }
    }

    for (idx, ed) in ast.enums.iter().enumerate() {
        let Some(&eid) = mod_env.local_enums.get(&(ed.span.file, ed.name)) else { continue };
        if eid.0 as usize != idx { continue; }
        let mut seen = HashSet::new();
        let mut variants = Vec::with_capacity(ed.variants.len());
        for vd in &ed.variants {
            if !seen.insert(vd.name) {
                diags.error("E0124", format!("duplicate variant '{}' in enum '{}'", interner.get(vd.name), interner.get(ed.name)), vd.span);
                continue;
            }
            let mut vfields = Vec::with_capacity(vd.fields.len());
            for &ft in &vd.fields {
                let fty = resolve_type_ast(ast, ft, interner, &mut types, &mod_env, diags);
                if types.flags(fty).has(TypeFlags::IS_NON_ESCAPING) {
                    diags.error(
                        "E0410",
                        format!("non-escaping view type {} cannot be stored in enum '{}' (ADR-006)", types.display(fty), interner.get(ed.name)),
                        vd.span,
                    );
                }
                vfields.push(fty);
            }
            variants.push(VariantDef { name: vd.name, name_str: interner.get(vd.name).to_owned(), fields: vfields, span: vd.span });
        }
        enums[eid.0 as usize].variants = variants;
    }

    // Pass 1c: unified recursive struct/enum/array cycle detection (E0072).
    let n_structs = structs.len();
    let mut color = vec![0u8; n_structs + enums.len()];
    for i in 0..n_structs {
        if color[i] == 0 {
            check_type_cycle(i, &structs, &enums, &types, &mut color, diags);
        }
    }
    for i in 0..enums.len() {
        let node = n_structs + i;
        if color[node] == 0 {
            check_type_cycle(node, &structs, &enums, &types, &mut color, diags);
        }
    }
    let mut layouts = LayoutCache::new();

    // Pass 1d: collect free functions, extern "C" signatures, and `impl` methods (including `Drop`).
    let mut struct_methods: HashMap<(StructId, Symbol), FnSig> = HashMap::new();
    let mut enum_methods: HashMap<(EnumId, Symbol), FnSig> = HashMap::new();
    let mut entry_fn = None;
    let mut all_decls: Vec<(String, &FnDecl, Option<TypeId>)> = Vec::with_capacity(ast.fns.len());

    for decl in &ast.fns {
        let mut params = Vec::with_capacity(decl.params.len());
        for p in &decl.params {
            let mode = match p.mode {
                ParamPass::Let => ParamMode::Let,
                ParamPass::Inout => ParamMode::Inout,
                ParamPass::Sink => ParamMode::Sink,
            };
            let ty = resolve_type_ast(ast, p.ty, interner, &mut types, &mod_env, diags);
            params.push((mode, ty));
        }
        let ret = match decl.ret {
            Some(r) => resolve_type_ast(ast, r, interner, &mut types, &mod_env, diags),
            None => TypeInterner::UNIT,
        };
        if decl.is_extern_c {
            if let Some(existing) = mod_env.extern_fns.get(&decl.name) {
                if existing.params == params && existing.ret == ret {
                    mod_env.extern_files.entry(decl.name).or_default().insert(decl.span.file);
                    mod_env.local_fns.insert((decl.span.file, decl.name), existing.clone());
                    continue;
                }
                diags.error("E0428", format!("conflicting extern \"C\" declaration '{}'", interner.get(decl.name)), decl.span);
                continue;
            }
            mod_env.extern_files.entry(decl.name).or_default().insert(decl.span.file);
        }
        let key = (decl.span.file, decl.name);
        if mod_env.local_fns.contains_key(&key) {
            diags.error("E0428", format!("duplicate function definition '{}'", interner.get(decl.name)), decl.span);
            continue;
        }
        let id = FuncId(all_decls.len() as u32);
        if decl.is_extern_c || decl.no_mangle {
            for (_, pty) in &params {
                reject_non_c_abi_type(*pty, &types, &enums, decl.span, diags);
            }
            reject_non_c_abi_type(ret, &types, &enums, decl.span, diags);
        }
        let fname = interner.get(decl.name).to_owned();
        if fname == "$input" {
            prelude_files.insert(decl.span.file);
            mod_env.add_prelude_file(decl.span.file);
        }
        if fname == "main" {
            entry_fn = Some(id);
        }
        let sig = FnSig { id, is_pub: decl.is_pub, file: decl.span.file, is_extern_c: decl.is_extern_c, params, ret };
        mod_env.local_fns.insert(key, sig.clone());
        if decl.is_pub {
            mod_env.pub_fns.insert(key, sig.clone());
        }
        if decl.is_extern_c {
            mod_env.extern_fns.insert(decl.name, sig);
        }
        all_decls.push((fname, decl, None));
    }

    for imp in &ast.impls {
        let tname = interner.get(imp.target);
        let (sid_opt, eid_opt, target_ty) = match mod_env.lookup_struct(imp.span.file, imp.target) {
            modules::Lookup::Found(sid) => (Some(sid), None, structs[sid.0 as usize].ty_id),
            _ => match mod_env.lookup_enum(imp.span.file, imp.target) {
                modules::Lookup::Found(eid) => (None, Some(eid), enums[eid.0 as usize].ty_id),
                _ => {
                    diags.error("E0412", format!("cannot `impl` unknown type '{tname}'"), imp.span);
                    continue;
                }
            },
        };
        for mdecl in &imp.methods {
            let mname = interner.get(mdecl.name);
            let id = FuncId(all_decls.len() as u32);
            let mangled = format!("{tname}__{mname}");
            let mut params = Vec::with_capacity(mdecl.params.len());
            for p in &mdecl.params {
                let mode = match p.mode {
                    ParamPass::Let => ParamMode::Let,
                    ParamPass::Inout => ParamMode::Inout,
                    ParamPass::Sink => ParamMode::Sink,
                };
                let ty = resolve_type_ast(ast, p.ty, interner, &mut types, &mod_env, diags);
                params.push((mode, ty));
            }
            let ret = match mdecl.ret {
                Some(r) => resolve_type_ast(ast, r, interner, &mut types, &mod_env, diags),
                None => TypeInterner::UNIT,
            };
            if mname == "drop" {
                let ok_sig = params.len() == 1
                    && params[0].0 == ParamMode::Inout
                    && params[0].1 == target_ty
                    && ret == TypeInterner::UNIT;
                if !ok_sig {
                    diags.error(
                        "E0185",
                        format!("`drop` on '{tname}' must have signature `fn drop(inout self)`"),
                        mdecl.span,
                    );
                } else if let Some(sid) = sid_opt {
                    structs[sid.0 as usize].drop_fn = Some(id);
                } else if let Some(eid) = eid_opt {
                    enums[eid.0 as usize].drop_fn = Some(id);
                }
            }
            let sig = FnSig { id, is_pub: mdecl.is_pub, file: mdecl.span.file, is_extern_c: false, params, ret };
            if let Some(sid) = sid_opt {
                if struct_methods.insert((sid, mdecl.name), sig).is_some() {
                    diags.error("E0428", format!("duplicate method '{mname}' on '{tname}'"), mdecl.span);
                }
            } else if let Some(eid) = eid_opt {
                if enum_methods.insert((eid, mdecl.name), sig).is_some() {
                    diags.error("E0428", format!("duplicate method '{mname}' on '{tname}'"), mdecl.span);
                }
            }
            all_decls.push((mangled, mdecl, Some(target_ty)));
        }
    }

    // ADR-017 §10: methods declared directly inside `struct Name:` (not only via a
    // separate `impl Name:` block). Same signature-collection logic as above.
    for sd in &ast.structs {
        let Some(&sid) = mod_env.local_structs.get(&(sd.span.file, sd.name)) else { continue };
        let tname = interner.get(sd.name);
        let target_ty = structs[sid.0 as usize].ty_id;
        for mdecl in &sd.methods {
            let mname = interner.get(mdecl.name);
            let id = FuncId(all_decls.len() as u32);
            let mangled = format!("{tname}__{mname}");
            let mut params = Vec::with_capacity(mdecl.params.len());
            for p in &mdecl.params {
                let mode = match p.mode {
                    ParamPass::Let => ParamMode::Let,
                    ParamPass::Inout => ParamMode::Inout,
                    ParamPass::Sink => ParamMode::Sink,
                };
                let ty = resolve_type_ast(ast, p.ty, interner, &mut types, &mod_env, diags);
                params.push((mode, ty));
            }
            let ret = match mdecl.ret {
                Some(r) => resolve_type_ast(ast, r, interner, &mut types, &mod_env, diags),
                None => TypeInterner::UNIT,
            };
            if mname == "drop" {
                let ok_sig = params.len() == 1
                    && params[0].0 == ParamMode::Inout
                    && params[0].1 == target_ty
                    && ret == TypeInterner::UNIT;
                if !ok_sig {
                    diags.error(
                        "E0185",
                        format!("`drop` on '{tname}' must have signature `fn drop(inout self)`"),
                        mdecl.span,
                    );
                } else {
                    structs[sid.0 as usize].drop_fn = Some(id);
                }
            }
            let sig = FnSig { id, is_pub: mdecl.is_pub, file: mdecl.span.file, is_extern_c: false, params, ret };
            if struct_methods.insert((sid, mdecl.name), sig).is_some() {
                diags.error("E0428", format!("duplicate method '{mname}' on '{tname}'"), mdecl.span);
            }
            all_decls.push((mangled, mdecl, Some(target_ty)));
        }
    }

    // Pass 1e: initialize non-cyclic aggregate flags (incorporating `drop_fn`) & fixed-point propagate.
    for i in 0..n_structs {
        if color[i] == 2 {
            let lay = layouts.layout_of_all(structs[i].ty_id, &types, &structs, &enums);
            let mut fl = if structs[i].drop_fn.is_some() {
                TypeFlags::NEEDS_DROP
            } else {
                TypeFlags::IS_COPY
            };
            if lay.size == 0 {
                fl |= TypeFlags::IS_ZST;
            }
            // `__Str` uses non-atomic refcounting and is explicitly NOT `Send`.
            if structs[i].name_str != "$Str" {
                fl |= TypeFlags::IS_SEND;
            }
            types.set_flags(structs[i].ty_id, TypeFlags(fl));
        }
    }
    for i in 0..enums.len() {
        if color[n_structs + i] == 2 {
            let lay = layouts.layout_of_all(enums[i].ty_id, &types, &structs, &enums);
            let mut fl = if enums[i].drop_fn.is_some() {
                TypeFlags::NEEDS_DROP
            } else {
                TypeFlags::IS_COPY
            };
            if lay.size == 0 {
                fl |= TypeFlags::IS_ZST;
            }
            fl |= TypeFlags::IS_SEND;
            types.set_flags(enums[i].ty_id, TypeFlags(fl));
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for i in 0..n_structs {
            if color[i] != 2 {
                continue;
            }
            let ty_id = structs[i].ty_id;
            let old = types.flags(ty_id);
            let mut fl = old.0;
            let is_unsafe_send = structs[i].unsafe_send;
            for f in &structs[i].fields {
                let ff = types.flags(f.ty);
                if !ff.has(TypeFlags::IS_COPY) { fl &= !TypeFlags::IS_COPY; }
                if ff.has(TypeFlags::IS_NON_ESCAPING) { fl |= TypeFlags::IS_NON_ESCAPING; }
                if ff.has(TypeFlags::CONTAINS_UNSAFE_CELL) { fl |= TypeFlags::CONTAINS_UNSAFE_CELL; }
                if ff.has(TypeFlags::NEEDS_DROP) { fl |= TypeFlags::NEEDS_DROP; }
                if is_unsafe_send {
                    if let TypeKind::RawPtr { inner, .. } = types.kind(f.ty) {
                        if !types.flags(*inner).has(TypeFlags::IS_SEND) {
                            fl &= !TypeFlags::IS_SEND;
                        }
                    } else if !ff.has(TypeFlags::IS_SEND) {
                        fl &= !TypeFlags::IS_SEND;
                    }
                } else if !ff.has(TypeFlags::IS_SEND) {
                    fl &= !TypeFlags::IS_SEND;
                }
            }
            if fl != old.0 {
                types.set_flags(ty_id, TypeFlags(fl));
                changed = true;
            }
        }
        for i in 0..enums.len() {
            if color[n_structs + i] != 2 {
                continue;
            }
            let ty_id = enums[i].ty_id;
            let old = types.flags(ty_id);
            let mut fl = old.0;
            for v in &enums[i].variants {
                for &fty in &v.fields {
                    let ff = types.flags(fty);
                    if !ff.has(TypeFlags::IS_COPY) { fl &= !TypeFlags::IS_COPY; }
                    if ff.has(TypeFlags::IS_NON_ESCAPING) { fl |= TypeFlags::IS_NON_ESCAPING; }
                    if ff.has(TypeFlags::CONTAINS_UNSAFE_CELL) { fl |= TypeFlags::CONTAINS_UNSAFE_CELL; }
                    if ff.has(TypeFlags::NEEDS_DROP) { fl |= TypeFlags::NEEDS_DROP; }
                    if !ff.has(TypeFlags::IS_SEND) { fl &= !TypeFlags::IS_SEND; }
                }
            }
            if fl != old.0 {
                types.set_flags(ty_id, TypeFlags(fl));
                changed = true;
            }
        }
    }
    // Containers with Drop elements (`__Grow[T]`, `enum`, `Vec[T]`, `Box[T]`)
    // now generate automatic element drop glue in `artha-ir`. Fixed arrays of
    // owning elements remain gated at construction sites (E0099).

    // Validate selective imports eagerly (`E0603` private / `E0432` unresolved).
    mod_env.validate_selective_imports(ast, interner, diags);

    // Deterministically mangle LLVM symbol names for all non-extern, non-no_mangle,
    // non-main Artha functions so they can never collide with each other OR hijack
    // C/libc symbols (e.g. `rename`, `read`, `write`, `sleep`, `remove`, `chmod`)
    // when exported across multiple CGUs.
    {
        for (fname, decl, _) in &mut all_decls {
            if !decl.is_extern_c && !decl.no_mangle && fname != "main" {
                *fname = format!("__artha_m{}_{}", decl.span.file.0, fname);
            }
        }
    }

    // Pass 2: topological return-type inference + typecheck + HIR lower + MVS checks.
    let n_fns = all_decls.len();
    let mut needs_ret_infer = vec![false; n_fns];
    let mut call_adj: Vec<Vec<usize>> = vec![Vec::new(); n_fns];
    for (idx, (_, decl, _)) in all_decls.iter().enumerate() {
        if decl.ret.is_none() {
            if let Some(bid) = decl.body {
                if block_has_value_return(ast, bid) {
                    needs_ret_infer[idx] = true;
                }
            }
        }
        if let Some(bid) = decl.body {
            let mut callees = Vec::new();
            collect_block_calls(ast, bid, &mut callees);
            for csym in callees {
                if let modules::Lookup::Found(sig) = mod_env.lookup_fn(decl.span.file, csym) {
                    call_adj[idx].push(sig.id.0 as usize);
                }
            }
        }
    }

    let mut topo_order: Vec<usize> = Vec::with_capacity(n_fns);
    let mut fn_color = vec![0u8; n_fns];
    fn dfs_fn(
        u: usize,
        call_adj: &[Vec<usize>],
        needs_ret_infer: &[bool],
        all_decls: &[(String, &FnDecl, Option<TypeId>)],
        fn_color: &mut [u8],
        topo_order: &mut Vec<usize>,
        diags: &mut DiagSink,
    ) {
        fn_color[u] = 1;
        for &v in &call_adj[u] {
            if v >= fn_color.len() {
                continue;
            }
            if fn_color[v] == 1 && (needs_ret_infer[u] || needs_ret_infer[v]) {
                let target = if needs_ret_infer[u] { u } else { v };
                let (ref fname, decl, _) = all_decls[target];
                diags.rich(
                    "E0308",
                    "Explicit return type required",
                    format!("'{fname}' is recursive, so its return type cannot be inferred automatically."),
                    Some(format!("fn int {fname}(...):")),
                    decl.span,
                );
            } else if fn_color[v] == 0 {
                dfs_fn(v, call_adj, needs_ret_infer, all_decls, fn_color, topo_order, diags);
            }
        }
        fn_color[u] = 2;
        topo_order.push(u);
    }
    for i in 0..n_fns {
        if fn_color[i] == 0 {
            dfs_fn(i, &call_adj, &needs_ret_infer, &all_decls, &mut fn_color, &mut topo_order, diags);
        }
    }

    let mut hir_fns_opt: Vec<Option<HirFn>> = vec![None; n_fns];
    let mut deferred_copy_errs: Vec<Vec<(&'static str, String, Span)>> = vec![Vec::new(); n_fns];
    for idx in topo_order {
        let (mangled_name, decl, impl_self_ty) = &all_decls[idx];
        let id = FuncId(idx as u32);
        let sig = if let Some(sty) = *impl_self_ty {
            match types.kind(sty) {
                TypeKind::Struct(sid) => struct_methods.get(&(*sid, decl.name)).cloned(),
                TypeKind::Enum(eid) => enum_methods.get(&(*eid, decl.name)).cloned(),
                _ => None,
            }
        } else {
            mod_env.local_fns.get(&(decl.span.file, decl.name)).cloned()
        };
        let Some(mut sig) = sig else { continue; };
        let infer_ret = needs_ret_infer[idx];
        let mut checker = FnChecker {
            ast,
            interner,
            types: &mut types,
            structs: &structs,
            enums: &enums,
            mod_env: &mod_env,
            enum_base_names,
            struct_methods: &struct_methods,
            enum_methods: &enum_methods,
            layouts: &mut layouts,
            diags,
            file: decl.span.file,
            prelude_files: &prelude_files,
            ret_ty: sig.ret,
            infer_ret,
            inferred_ret: None,
            locals: Vec::new(),
            scopes: vec![HashMap::new()],
            initialized: HashSet::new(),
            moved: HashSet::new(),
            in_unsafe: false,
            loop_depth: 0,
            loop_breaks: Vec::new(),
            temp_name,
            params: &sig.params,
            is_mono_instance: decl.is_mono_instance,
            deferred_errors: Vec::new(),
        };
        let mut hir_params = Vec::with_capacity(decl.params.len());
        for (p, (mode, ty)) in decl.params.iter().zip(sig.params.iter()) {
            let lid = checker.add_local(
                p.name,
                *ty,
                *mode == ParamMode::Inout || *mode == ParamMode::Sink,
                *mode == ParamMode::Inout,
                p.span,
            );
            checker.initialized.insert(lid);
            hir_params.push(HirParam {
                local: lid,
                mode: *mode,
                ty: *ty,
                span: p.span,
            });
        }

        let body = decl.body.map(|bid| {
            let expected_b = if infer_ret { None } else { Some(sig.ret) };
            let b = checker.check_block(bid, expected_b);
            let bty = b.ty;
            if infer_ret {
                sig.ret = checker.inferred_ret.unwrap_or(TypeInterner::UNIT);
            } else if bty != sig.ret
                && bty != TypeInterner::NEVER
                && bty != TypeInterner::ERROR
                && sig.ret != TypeInterner::ERROR
                && !(sig.ret == TypeInterner::UNIT && b.tail.is_none())
            {
                checker.diags.error(
                    "E0308",
                    format!(
                        "mismatched return type in '{mangled_name}': expected {}, found {}",
                        checker.types.display(sig.ret),
                        checker.types.display(bty)
                    ),
                    decl.span,
                );
            }
            b
        });

        let checker_locals = checker.locals;
        deferred_copy_errs[idx] = checker.deferred_errors;
        if infer_ret {
            if let Some(sty) = *impl_self_ty {
                match types.kind(sty) {
                    TypeKind::Struct(sid) => {
                        if let Some(entry) = struct_methods.get_mut(&(*sid, decl.name)) {
                            entry.ret = sig.ret;
                        }
                    }
                    TypeKind::Enum(eid) => {
                        if let Some(entry) = enum_methods.get_mut(&(*eid, decl.name)) {
                            entry.ret = sig.ret;
                        }
                    }
                    _ => {}
                }
            } else {
                let key = (decl.span.file, decl.name);
                if let Some(entry) = mod_env.local_fns.get_mut(&key) {
                    entry.ret = sig.ret;
                }
                if decl.is_pub {
                    if let Some(entry) = mod_env.pub_fns.get_mut(&key) {
                        entry.ret = sig.ret;
                    }
                }
            }
        }

        hir_fns_opt[idx] = Some(HirFn {
            id,
            name: decl.name,
            name_str: mangled_name.clone(),
            is_pub: decl.is_pub,
            is_extern_c: decl.is_extern_c,
            no_mangle: decl.no_mangle,
            params: hir_params,
            ret: sig.ret,
            locals: checker_locals,
            body,
            span: decl.span,
        });
    }
    let hir_fns: Vec<HirFn> = hir_fns_opt.into_iter().flatten().collect();

    // Emit deferred diagnostics for instantiated generic methods that are actually reachable.
    if deferred_copy_errs.iter().any(|v| !v.is_empty()) {
        let mut id_to_pos: HashMap<FuncId, usize> = HashMap::new();
        for (pos, f) in hir_fns.iter().enumerate() {
            id_to_pos.insert(f.id, pos);
        }
        let mut work: Vec<FuncId> = Vec::new();
        let mut reachable: HashSet<FuncId> = HashSet::new();
        for f in &hir_fns {
            let idx = f.id.0 as usize;
            let is_root = !all_decls[idx].1.is_mono_instance;
            if is_root && reachable.insert(f.id) {
                work.push(f.id);
            }
        }
        for s in &structs {
            if let Some(df) = s.drop_fn {
                if reachable.insert(df) {
                    work.push(df);
                }
            }
        }
        for e in &enums {
            if let Some(df) = e.drop_fn {
                if reachable.insert(df) {
                    work.push(df);
                }
            }
        }
        while let Some(fid) = work.pop() {
            if let Some(&pos) = id_to_pos.get(&fid) {
                if let Some(ref b) = hir_fns[pos].body {
                    let mut callees = Vec::new();
                    collect_hir_block_calls(b, &mut callees);
                    for c in callees {
                        if reachable.insert(c) {
                            work.push(c);
                        }
                    }
                }
            }
        }
        for fid in reachable {
            for (code, msg, sp) in std::mem::take(&mut deferred_copy_errs[fid.0 as usize]) {
                diags.error(code, msg, sp);
            }
        }
    }

    let mut extern_files: HashMap<String, Vec<artha_syntax::FileId>> = HashMap::new();
    for (sym, fids) in &mod_env.extern_files {
        extern_files.insert(
            interner.get(*sym).to_owned(),
            fids.iter().copied().collect(),
        );
    }

    HirProgram {
        structs,
        enums,
        fns: hir_fns,
        types,
        layouts,
        entry_fn,
        extern_files,
        mono_raw: mono.raw_requests as usize,
        mono_dedup: mono.unique_insts as usize,
    }
}

fn check_type_cycle(
    node: usize,
    structs: &[StructDef],
    enums: &[EnumDef],
    types: &TypeInterner,
    color: &mut [u8],
    diags: &mut DiagSink,
) -> bool {
    let n_structs = structs.len();
    color[node] = 1;
    let mut bad = false;
    let (name_str, span) = if node < n_structs {
        (structs[node].name_str.as_str(), structs[node].span)
    } else {
        (enums[node - n_structs].name_str.as_str(), enums[node - n_structs].span)
    };

    let visit_ty = |ty: TypeId, color: &mut [u8], diags: &mut DiagSink| -> bool {
        let mut cur = ty;
        loop {
            match types.kind(cur) {
                TypeKind::Array { elem, .. } => cur = *elem,
                TypeKind::Struct(child) => {
                    let ci = child.0 as usize;
                    if color[ci] == 1 {
                        diags.error(
                            "E0072",
                            format!("recursive type '{name_str}' has infinite size (use indirection such as raw pointer)"),
                            span,
                        );
                        return true;
                    } else if color[ci] == 0 {
                        return check_type_cycle(ci, structs, enums, types, color, diags);
                    }
                    return false;
                }
                TypeKind::Enum(child) => {
                    let ci = n_structs + child.0 as usize;
                    if color[ci] == 1 {
                        diags.error(
                            "E0072",
                            format!("recursive type '{name_str}' has infinite size (use indirection such as raw pointer)"),
                            span,
                        );
                        return true;
                    } else if color[ci] == 0 {
                        return check_type_cycle(ci, structs, enums, types, color, diags);
                    }
                    return false;
                }
                _ => return false,
            }
        }
    };

    if node < n_structs {
        for f in &structs[node].fields {
            if visit_ty(f.ty, color, diags) {
                bad = true;
            }
        }
    } else {
        for v in &enums[node - n_structs].variants {
            for &fty in &v.fields {
                if visit_ty(fty, color, diags) {
                    bad = true;
                }
            }
        }
    }
    color[node] = if bad { 3 } else { 2 };
    bad
}

fn reject_non_c_abi_type(
    ty: TypeId,
    types: &TypeInterner,
    enums: &[EnumDef],
    span: Span,
    diags: &mut DiagSink,
) {
    match types.kind(ty) {
        TypeKind::Struct(_) if Some(ty) == types.string || types.is_grow(ty) => {
            diags.error("E0099", format!("{} cannot cross an extern C boundary", types.display(ty)), span);
        }
        TypeKind::Slice { .. } => {
            diags.error(
                "E0099",
                format!("non-escaping {} cannot cross `extern \"C\"` / `#[no_mangle]` boundary (pass ptr + len)", types.display(ty)),
                span,
            );
        }
        TypeKind::Enum(eid) => {
            let ed = &enums[eid.0 as usize];
            if ed.variants.iter().any(|v| !v.fields.is_empty()) {
                diags.error(
                    "E0099",
                    format!("payload enum '{}' cannot cross `extern \"C\"` / `#[no_mangle]` boundary yet", ed.name_str),
                    span,
                );
            }
        }
        _ => {}
    }
}

fn resolve_type_ast(
    ast: &Ast,
    id: TypeAstId,
    interner: &Interner,
    types: &mut TypeInterner,
    mod_env: &modules::ModuleEnv,
    diags: &mut DiagSink,
) -> TypeId {
    let t = &ast.types[id.0 as usize];
    match t.kind {
        TypeAstKind::Unit => TypeInterner::UNIT,
        TypeAstKind::Never => TypeInterner::NEVER,
        TypeAstKind::Error => TypeInterner::ERROR,
        TypeAstKind::Named(sym) => {
            let name = interner.get(sym);
            if let Some(ty) = types.by_name(name) {
                return ty;
            }
            match mod_env.lookup_alias(t.span.file, sym) {
                modules::Lookup::Found(ty) => return ty,
                modules::Lookup::Private(_) => {
                    diags.error("E0603", format!("type alias '{name}' is private"), t.span);
                    return TypeInterner::ERROR;
                }
                modules::Lookup::Ambiguous(_) => {
                    diags.error("E0659", format!("ambiguous type alias '{name}': imported from multiple modules"), t.span);
                    return TypeInterner::ERROR;
                }
                modules::Lookup::Missing => {}
            }
            match mod_env.lookup_struct(t.span.file, sym) {
                modules::Lookup::Found(sid) => return types.intern(TypeKind::Struct(sid)),
                modules::Lookup::Private(_) => {
                    diags.error("E0603", format!("struct '{name}' is private"), t.span);
                    return TypeInterner::ERROR;
                }
                modules::Lookup::Ambiguous(_) => {
                    diags.error("E0659", format!("ambiguous struct '{name}': imported from multiple modules"), t.span);
                    return TypeInterner::ERROR;
                }
                modules::Lookup::Missing => {}
            }
            match mod_env.lookup_enum(t.span.file, sym) {
                modules::Lookup::Found(eid) => types.intern(TypeKind::Enum(eid)),
                modules::Lookup::Private(_) => {
                    diags.error("E0603", format!("enum '{name}' is private"), t.span);
                    TypeInterner::ERROR
                }
                modules::Lookup::Ambiguous(_) => {
                    diags.error("E0659", format!("ambiguous enum '{name}': imported from multiple modules"), t.span);
                    TypeInterner::ERROR
                }
                modules::Lookup::Missing => {
                    diags.error("E0412", format!("unknown type '{name}'"), t.span);
                    TypeInterner::ERROR
                }
            }
        }
        TypeAstKind::RawPtr { mutable, inner } => {
            let inner_ty = resolve_type_ast(ast, inner, interner, types, mod_env, diags);
            types.intern(TypeKind::RawPtr { mutable, inner: inner_ty })
        }
        TypeAstKind::Array { elem, len } => {
            let elem_ty = resolve_type_ast(ast, elem, interner, types, mod_env, diags);
            if types.flags(elem_ty).has(TypeFlags::IS_NON_ESCAPING) {
                diags.error(
                    "E0410",
                    format!("non-escaping view type {} cannot be stored in array (ADR-006)", types.display(elem_ty)),
                    t.span,
                );
            }
            types.intern(TypeKind::Array { elem: elem_ty, len })
        }
        TypeAstKind::Slice { elem, mutable } => {
            let elem_ty = resolve_type_ast(ast, elem, interner, types, mod_env, diags);
            types.intern(TypeKind::Slice { elem: elem_ty, mutable })
        }
        TypeAstKind::GrowArray { elem } => {
            let _ = resolve_type_ast(ast, elem, interner, types, mod_env, diags);
            diags.error("E0412", "growable array type was not monomorphized", t.span);
            TypeInterner::ERROR
        }
        TypeAstKind::GenericApp { name, .. } => {
            diags.error(
                "E0107",
                format!("unresolved generic type '{}'", interner.get(name)),
                t.span,
            );
            TypeInterner::ERROR
        }
    }
}

/// Validates and applies a numeric representation override (ADR-017 §2), e.g.
/// `int health:i8`. The override must belong to the same family (signed/unsigned
/// int, or float) as the base type-first alias; otherwise the base type is kept
/// and a diagnostic is reported.
fn apply_width_override(
    types: &TypeInterner,
    interner: &Interner,
    diags: &mut DiagSink,
    base_ty: TypeId,
    override_sym: Symbol,
    span: Span,
) -> TypeId {
    let name = interner.get(override_sym);
    let Some(ov_ty) = types.by_name(name) else {
        diags.error("E0412", format!("unknown width override ':{name}'"), span);
        return base_ty;
    };
    let family_ok = if types.is_signed_int(base_ty) {
        types.is_signed_int(ov_ty)
    } else if types.is_unsigned_int(base_ty) {
        types.is_unsigned_int(ov_ty)
    } else if types.is_float(base_ty) {
        types.is_float(ov_ty)
    } else {
        false
    };
    if !family_ok {
        let family = if types.is_signed_int(base_ty) {
            "a signed integer"
        } else if types.is_unsigned_int(base_ty) {
            "an unsigned integer"
        } else if types.is_float(base_ty) {
            "a floating-point"
        } else {
            "a matching"
        };
        diags.rich(
            "E0308",
            "Incompatible data types",
            format!(
                "{} requires {} type, but {} is not in that family.",
                types.display(base_ty),
                family,
                types.display(ov_ty)
            ),
            None,
            span,
        );
        return base_ty;
    }
    ov_ty
}

/// Resolves a `for` loop's step clause (ADR-017 §8) to a direction and an
/// optional explicit step-amount expression (`None` means the implicit `1`).
fn for_step_info(kind: &ForStepKind) -> (bool, Option<ExprId>) {
    match kind {
        ForStepKind::Inc => (true, None),
        ForStepKind::Add(e) => (true, Some(*e)),
        ForStepKind::Dec => (false, None),
        ForStepKind::Sub(e) => (false, Some(*e)),
    }
}

struct FnChecker<'a> {
    ast: &'a Ast,
    interner: &'a Interner,
    types: &'a mut TypeInterner,
    structs: &'a [StructDef],
    enums: &'a [EnumDef],
    mod_env: &'a modules::ModuleEnv,
    enum_base_names: &'a HashMap<Symbol, Symbol>,
    struct_methods: &'a HashMap<(StructId, Symbol), FnSig>,
    enum_methods: &'a HashMap<(EnumId, Symbol), FnSig>,
    layouts: &'a mut LayoutCache,
    diags: &'a mut DiagSink,
    file: FileId,
    prelude_files: &'a HashSet<FileId>,
    ret_ty: TypeId,
    infer_ret: bool,
    inferred_ret: Option<TypeId>,
    locals: Vec<HirLocal>,
    scopes: Vec<HashMap<Symbol, LocalId>>,
    initialized: HashSet<LocalId>,
    moved: HashSet<LocalId>,
    in_unsafe: bool,
    loop_depth: u32,
    loop_breaks: Vec<Vec<HashSet<LocalId>>>,
    temp_name: Symbol,
    params: &'a [(ParamMode, TypeId)],
    is_mono_instance: bool,
    deferred_errors: Vec<(&'static str, String, Span)>,
}

impl<'a> FnChecker<'a> {
    fn add_local(
        &mut self,
        name: Symbol,
        ty: TypeId,
        mutable: bool,
        is_param_inout: bool,
        span: Span,
    ) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        self.locals.push(HirLocal {
            id,
            name,
            ty,
            mutable,
            is_param_inout,
            derived_from_local: false,
            span,
        });
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, id);
        }
        id
    }

    fn lookup_local(&self, name: Symbol) -> Option<LocalId> {
        for sc in self.scopes.iter().rev() {
            if let Some(&id) = sc.get(&name) {
                return Some(id);
            }
        }
        None
    }

    fn check_block(&mut self, bid: BlockId, expected_tail: Option<TypeId>) -> HirBlock {
        let b = &self.ast.blocks[bid.0 as usize];
        self.scopes.push(HashMap::new());
        let mut stmts = Vec::with_capacity(b.stmts.len());
        let mut diverged = false;

        for &sid in &b.stmts {
            let st = &self.ast.stmts[sid.0 as usize];
            match &st.kind {
                StmtKind::VarDecl { is_const, ty, name, width_override, init } => {
                    let mutable = !*is_const;
                    let mut ann_ty = ty.map(|tid| {
                        resolve_type_ast(self.ast, tid, self.interner, self.types, self.mod_env, self.diags)
                    });
                    if let (Some(base), Some(ov)) = (ann_ty, width_override) {
                        ann_ty = Some(apply_width_override(self.types, self.interner, self.diags, base, *ov, st.span));
                    }
                    if let Some(t) = ann_ty {
                        self.check_type_visible(t, st.span);
                    }
                    match init {
                        Some(init_eid) => {
                            let init_hir = self.check_expr(*init_eid, ann_ty);
                            let final_ty = ann_ty.unwrap_or(init_hir.ty);
                            self.expect_ty(final_ty, init_hir.ty, init_hir.span);
                            self.check_move_transfer(&init_hir, "binding");
                            let derived = expr_derived_from_local(&init_hir, &self.locals);
                            let lid = self.add_local(*name, final_ty, mutable, false, st.span);
                            self.locals[lid.0 as usize].derived_from_local = derived;
                            self.initialized.insert(lid);
                            self.moved.remove(&lid);
                            stmts.push(HirStmt::Let {
                                local: lid,
                                init: init_hir,
                                span: st.span,
                            });
                        }
                        None => {
                            let Some(final_ty) = ann_ty else {
                                self.diags.error(
                                    "E0282",
                                    format!(
                                        "cannot infer type of uninitialized variable '{}'; add an explicit type",
                                        self.interner.get(*name)
                                    ),
                                    st.span,
                                );
                                continue;
                            };
                            // Definite-init analysis (ADR-016/017): the local exists but is not
                            // marked initialized, so any read before a real assignment reports E0381.
                            self.add_local(*name, final_ty, mutable, false, st.span);
                        }
                    }
                }
                StmtKind::IncDec { target, fields, index, is_inc } => {
                    let Some(lid) = self.lookup_local(*target) else {
                        self.diags.error(
                            "E0425",
                            format!("cannot find variable '{}'", self.interner.get(*target)),
                            st.span,
                        );
                        continue;
                    };
                    let writing_through_slice = fields.is_empty()
                        && index.is_some()
                        && matches!(self.types.kind(self.locals[lid.0 as usize].ty), TypeKind::Slice { .. });
                    if !writing_through_slice && !self.locals[lid.0 as usize].mutable {
                        self.diags.error(
                            "E0384",
                            format!(
                                "cannot assign to immutable `const` variable '{}'",
                                self.interner.get(*target)
                            ),
                            st.span,
                        );
                    }
                    let mut cur_ty = self.locals[lid.0 as usize].ty;
                    let mut field_path = Vec::with_capacity(fields.len());
                    let mut lhs_expr = HirExpr {
                        kind: HirExprKind::Local(lid),
                        ty: cur_ty,
                        span: st.span,
                    };
                    for &fsym in fields {
                        if let TypeKind::Struct(sid) = self.types.kind(cur_ty).clone() {
                            if let Some((fidx, fd)) = self.structs[sid.0 as usize]
                                .fields
                                .iter()
                                .enumerate()
                                .find(|(_, f)| f.name == fsym)
                            {
                                field_path.push((sid, fidx));
                                cur_ty = fd.ty;
                                lhs_expr = HirExpr {
                                    kind: HirExprKind::Field {
                                        base: Box::new(lhs_expr),
                                        struct_id: sid,
                                        field_idx: fidx,
                                    },
                                    ty: cur_ty,
                                    span: st.span,
                                };
                            } else {
                                self.diags.error(
                                    "E0609",
                                    format!(
                                        "no field '{}' on struct '{}'",
                                        self.interner.get(fsym),
                                        self.structs[sid.0 as usize].name_str
                                    ),
                                    st.span,
                                );
                                cur_ty = TypeInterner::ERROR;
                                break;
                            }
                        } else if cur_ty != TypeInterner::ERROR {
                            self.diags.error(
                                "E0609",
                                format!(
                                    "cannot access field '{}' on non-struct {}",
                                    self.interner.get(fsym),
                                    self.types.display(cur_ty)
                                ),
                                st.span,
                            );
                            cur_ty = TypeInterner::ERROR;
                            break;
                        }
                    }

                    let mut idx_hir_opt = None;
                    if let Some(idx_eid) = index {
                        let idx_e = self.check_expr(*idx_eid, Some(TypeInterner::I32));
                        if !self.types.is_int(idx_e.ty) && idx_e.ty != TypeInterner::ERROR {
                            self.diags.error(
                                "E0308",
                                format!("array index must be integer, found {}", self.types.display(idx_e.ty)),
                                idx_e.span,
                            );
                        }
                        // Evaluate index expression once for IncDec so
                        // side-effecting indices like `a[next(c)]++` never run twice.
                        let idx_e = if !matches!(idx_e.kind, HirExprKind::Local(_) | HirExprKind::IntLit(_)) {
                            self.temp(idx_e, &mut stmts)
                        } else {
                            idx_e
                        };
                        if let TypeKind::Array { elem, len } = self.types.kind(cur_ty).clone() {
                            lhs_expr = HirExpr {
                                kind: HirExprKind::Index {
                                    base: Box::new(lhs_expr),
                                    elem,
                                    len,
                                    index: Box::new(idx_e.clone()),
                                },
                                ty: elem,
                                span: st.span,
                            };
                            cur_ty = elem;
                            idx_hir_opt = Some(idx_e);
                        } else if let TypeKind::Slice { elem, mutable } = self.types.kind(cur_ty).clone() {
                            if !mutable {
                                self.diags.error(
                                    "E0384",
                                    "cannot write through immutable `Slice[T]` (use `MutSlice[T]`)",
                                    st.span,
                                );
                            }
                            let bin_op = if *is_inc { BinOp::Add } else { BinOp::Sub };
                            let lhs_slice = HirExpr {
                                kind: HirExprKind::SliceIndex {
                                    slice: Box::new(lhs_expr),
                                    elem,
                                    index: Box::new(idx_e.clone()),
                                },
                                ty: elem,
                                span: st.span,
                            };
                            let one = HirExpr { kind: HirExprKind::IntLit(1), ty: elem, span: st.span };
                            let final_val = self.check_binary_types(bin_op, lhs_slice, one, st.span);
                            stmts.push(HirStmt::Expr(HirExpr {
                                kind: HirExprKind::SliceStore {
                                    slice_local: lid,
                                    elem,
                                    index: Box::new(idx_e),
                                    value: Box::new(final_val),
                                },
                                ty: TypeInterner::UNIT,
                                span: st.span,
                            }));
                            continue;
                        } else if let Some((elem, suf)) = self.types.grow_info(cur_ty).map(|(e, s)| (e, s.to_owned())) {
                            if !fields.is_empty() {
                                self.diags.error(
                                    "E0608",
                                    "indexed write on growable array field requires a local variable binding",
                                    st.span,
                                );
                                continue;
                            }
                            if !self.types.is_int(elem) {
                                self.diags.error(
                                    "E0308",
                                    format!(
                                        "'{}' requires an integer element type, found {}",
                                        if *is_inc { "++" } else { "--" },
                                        self.types.display(elem)
                                    ),
                                    st.span,
                                );
                                continue;
                            }
                            let idx_i64 = if idx_e.ty == TypeInterner::I64 || idx_e.ty == TypeInterner::ERROR {
                                idx_e
                            } else {
                                let isp = idx_e.span;
                                HirExpr {
                                    kind: HirExprKind::Cast { expr: Box::new(idx_e), to: TypeInterner::I64 },
                                    ty: TypeInterner::I64,
                                    span: isp,
                                }
                            };
                            let bin_op = if *is_inc { BinOp::Add } else { BinOp::Sub };
                            let cur_el = self.builtin(
                                &format!("$get__{suf}"),
                                vec![lhs_expr.clone(), idx_i64.clone()],
                                st.span,
                            );
                            let one = HirExpr { kind: HirExprKind::IntLit(1), ty: elem, span: st.span };
                            let final_val = self.check_binary_types(bin_op, cur_el, one, st.span);
                            stmts.push(HirStmt::Expr(self.builtin(
                                &format!("$set__{suf}"),
                                vec![lhs_expr, idx_i64, final_val],
                                st.span,
                            )));
                            continue;
                        } else if cur_ty != TypeInterner::ERROR {
                            self.diags.error(
                                "E0608",
                                format!("cannot index into non-array type {}", self.types.display(cur_ty)),
                                st.span,
                            );
                            cur_ty = TypeInterner::ERROR;
                        }
                    }

                    if cur_ty != TypeInterner::ERROR && !self.types.is_int(cur_ty) {
                        self.diags.error(
                            "E0308",
                            format!(
                                "'{}' requires an integer type, found {}",
                                if *is_inc { "++" } else { "--" },
                                self.types.display(cur_ty)
                            ),
                            st.span,
                        );
                    }
                    let bin_op = if *is_inc { BinOp::Add } else { BinOp::Sub };
                    let one = HirExpr { kind: HirExprKind::IntLit(1), ty: cur_ty, span: st.span };
                    let final_val = self.check_binary_types(bin_op, lhs_expr, one, st.span);
                    if fields.is_empty() && idx_hir_opt.is_none() {
                        self.initialized.insert(lid);
                        self.moved.remove(&lid);
                    }
                    stmts.push(HirStmt::Assign {
                        local: lid,
                        field_path,
                        index: idx_hir_opt,
                        value: final_val,
                        span: st.span,
                    });
                }
                StmtKind::Const { name, ty, init } => {
                    let ann_ty = ty.map(|tid| {
                        resolve_type_ast(self.ast, tid, self.interner, self.types, self.mod_env, self.diags)
                    });
                    let init_hir = self.check_expr(*init, ann_ty);
                    let final_ty = ann_ty.unwrap_or(init_hir.ty);
                    self.expect_ty(final_ty, init_hir.ty, init_hir.span);
                    self.check_move_transfer(&init_hir, "binding");
                    let derived = expr_derived_from_local(&init_hir, &self.locals);
                    let lid = self.add_local(*name, final_ty, false, false, st.span);
                    self.locals[lid.0 as usize].derived_from_local = derived;
                    self.initialized.insert(lid);
                    self.moved.remove(&lid);
                    stmts.push(HirStmt::Let {
                        local: lid,
                        init: init_hir,
                        span: st.span,
                    });
                }
                StmtKind::Assign {
                    target,
                    ty,
                    fields,
                    index,
                    op,
                    value,
                } => {
                    // ADR-016: `x = expr` declares a new mutable local if not in scope (or if typed).
                    if fields.is_empty()
                        && index.is_none()
                        && *op == AssignOp::Assign
                        && (ty.is_some() || self.lookup_local(*target).is_none())
                    {
                        let ann_ty = ty.map(|tid| {
                            resolve_type_ast(self.ast, tid, self.interner, self.types, self.mod_env, self.diags)
                        });
                        let init_hir = self.check_expr(*value, ann_ty);
                        let final_ty = ann_ty.unwrap_or(init_hir.ty);
                        self.expect_ty(final_ty, init_hir.ty, init_hir.span);
                        self.check_move_transfer(&init_hir, "assignment");
                        let derived = expr_derived_from_local(&init_hir, &self.locals);
                        let lid = self.add_local(*target, final_ty, true, false, st.span);
                        self.locals[lid.0 as usize].derived_from_local = derived;
                        self.initialized.insert(lid);
                        self.moved.remove(&lid);
                        stmts.push(HirStmt::Let {
                            local: lid,
                            init: init_hir,
                            span: st.span,
                        });
                        continue;
                    }

                    let Some(lid) = self.lookup_local(*target) else {
                        self.diags.error(
                            "E0425",
                            format!("cannot find variable '{}'", self.interner.get(*target)),
                            st.span,
                        );
                        continue;
                    };
                    let writing_through_slice = fields.is_empty()
                        && index.is_some()
                        && matches!(
                            self.types.kind(self.locals[lid.0 as usize].ty),
                            TypeKind::Slice { .. }
                        );
                    if !writing_through_slice && !self.locals[lid.0 as usize].mutable {
                        self.diags.error(
                            "E0384",
                            format!(
                                "cannot assign to immutable `const` variable '{}'",
                                self.interner.get(*target)
                            ),
                            st.span,
                        );
                    }
                    let mut cur_ty = self.locals[lid.0 as usize].ty;
                    let mut field_path = Vec::with_capacity(fields.len());
                    let mut lhs_expr = HirExpr {
                        kind: HirExprKind::Local(lid),
                        ty: cur_ty,
                        span: st.span,
                    };
                    for &fsym in fields {
                        if let TypeKind::Struct(sid) = self.types.kind(cur_ty).clone() {
                            if let Some((fidx, fd)) = self.structs[sid.0 as usize]
                                .fields
                                .iter()
                                .enumerate()
                                .find(|(_, f)| f.name == fsym)
                            {
                                field_path.push((sid, fidx));
                                cur_ty = fd.ty;
                                lhs_expr = HirExpr {
                                    kind: HirExprKind::Field {
                                        base: Box::new(lhs_expr),
                                        struct_id: sid,
                                        field_idx: fidx,
                                    },
                                    ty: cur_ty,
                                    span: st.span,
                                };
                            } else {
                                self.diags.error(
                                    "E0609",
                                    format!(
                                        "no field '{}' on struct '{}'",
                                        self.interner.get(fsym),
                                        self.structs[sid.0 as usize].name_str
                                    ),
                                    st.span,
                                );
                                cur_ty = TypeInterner::ERROR;
                                break;
                            }
                        } else if cur_ty != TypeInterner::ERROR {
                            self.diags.error(
                                "E0609",
                                format!(
                                    "cannot access field '{}' on non-struct {}",
                                    self.interner.get(fsym),
                                    self.types.display(cur_ty)
                                ),
                                st.span,
                            );
                            cur_ty = TypeInterner::ERROR;
                            break;
                        }
                    }

                    let mut idx_hir_opt = None;
                    if let Some(idx_eid) = index {
                        let idx_e = self.check_expr(*idx_eid, Some(TypeInterner::I32));
                        if !self.types.is_int(idx_e.ty) && idx_e.ty != TypeInterner::ERROR {
                            self.diags.error(
                                "E0308",
                                format!("array index must be integer, found {}", self.types.display(idx_e.ty)),
                                idx_e.span,
                            );
                        }
                        // Evaluate index expression once for compound assignments so
                        // side-effecting indices like `a[next(c)] += 5` never run twice.
                        let idx_e = if *op != AssignOp::Assign
                            && !matches!(idx_e.kind, HirExprKind::Local(_) | HirExprKind::IntLit(_))
                        {
                            self.temp(idx_e, &mut stmts)
                        } else {
                            idx_e
                        };
                        if let TypeKind::Array { elem, len } = self.types.kind(cur_ty).clone() {
                            lhs_expr = HirExpr {
                                kind: HirExprKind::Index {
                                    base: Box::new(lhs_expr),
                                    elem,
                                    len,
                                    index: Box::new(idx_e.clone()),
                                },
                                ty: elem,
                                span: st.span,
                            };
                            cur_ty = elem;
                            idx_hir_opt = Some(idx_e);
                        } else if let TypeKind::Slice { elem, mutable } = self.types.kind(cur_ty).clone() {
                            if !mutable {
                                self.diags.error(
                                    "E0384",
                                    "cannot write through immutable `Slice[T]` (use `MutSlice[T]`)",
                                    st.span,
                                );
                            }
                            let rhs_hir = self.check_expr(*value, Some(elem));
                            self.expect_ty(elem, rhs_hir.ty, rhs_hir.span);
                            let final_val = match op {
                                AssignOp::Assign => rhs_hir,
                                _ => {
                                    let bin_op = match op {
                                        AssignOp::Add => BinOp::Add,
                                        AssignOp::Sub => BinOp::Sub,
                                        AssignOp::Mul => BinOp::Mul,
                                        AssignOp::Div => BinOp::Div,
                                        AssignOp::Rem => BinOp::Rem,
                                        AssignOp::BitAnd => BinOp::BitAnd,
                                        AssignOp::BitOr => BinOp::BitOr,
                                        AssignOp::BitXor => BinOp::BitXor,
                                        AssignOp::Shl => BinOp::Shl,
                                        AssignOp::Shr => BinOp::Shr,
                                        AssignOp::Assign => unreachable!(),
                                    };
                                    let lhs_slice = HirExpr {
                                        kind: HirExprKind::SliceIndex {
                                            slice: Box::new(lhs_expr),
                                            elem,
                                            index: Box::new(idx_e.clone()),
                                        },
                                        ty: elem,
                                        span: st.span,
                                    };
                                    self.check_binary_types(bin_op, lhs_slice, rhs_hir, st.span)
                                }
                            };
                            stmts.push(HirStmt::Expr(HirExpr {
                                kind: HirExprKind::SliceStore {
                                    slice_local: lid,
                                    elem,
                                    index: Box::new(idx_e),
                                    value: Box::new(final_val),
                                },
                                ty: TypeInterner::UNIT,
                                span: st.span,
                            }));
                            continue;
                        } else if let Some((elem, suf)) = self.types.grow_info(cur_ty).map(|(e, s)| (e, s.to_owned())) {
                            if !fields.is_empty() {
                                self.diags.error(
                                    "E0608",
                                    "indexed write on growable array field requires a local variable binding",
                                    st.span,
                                );
                                continue;
                            }
                            let idx_i64 = if idx_e.ty == TypeInterner::I64 || idx_e.ty == TypeInterner::ERROR {
                                idx_e
                            } else {
                                let isp = idx_e.span;
                                HirExpr {
                                    kind: HirExprKind::Cast { expr: Box::new(idx_e), to: TypeInterner::I64 },
                                    ty: TypeInterner::I64,
                                    span: isp,
                                }
                            };
                            let rhs_hir = self.check_expr(*value, Some(elem));
                            self.expect_ty(elem, rhs_hir.ty, rhs_hir.span);
                            self.check_move_transfer(&rhs_hir, "growable array element");
                            let final_val = match op {
                                AssignOp::Assign => rhs_hir,
                                _ => {
                                    let bin_op = match op {
                                        AssignOp::Add => BinOp::Add,
                                        AssignOp::Sub => BinOp::Sub,
                                        AssignOp::Mul => BinOp::Mul,
                                        AssignOp::Div => BinOp::Div,
                                        AssignOp::Rem => BinOp::Rem,
                                        AssignOp::BitAnd => BinOp::BitAnd,
                                        AssignOp::BitOr => BinOp::BitOr,
                                        AssignOp::BitXor => BinOp::BitXor,
                                        AssignOp::Shl => BinOp::Shl,
                                        AssignOp::Shr => BinOp::Shr,
                                        AssignOp::Assign => unreachable!(),
                                    };
                                    let cur_el = self.builtin(
                                        &format!("$get__{suf}"),
                                        vec![lhs_expr.clone(), idx_i64.clone()],
                                        st.span,
                                    );
                                    self.check_binary_types(bin_op, cur_el, rhs_hir, st.span)
                                }
                            };
                            stmts.push(HirStmt::Expr(self.builtin(
                                &format!("$set__{suf}"),
                                vec![lhs_expr, idx_i64, final_val],
                                st.span,
                            )));
                            continue;
                        } else if cur_ty != TypeInterner::ERROR {
                            self.diags.error(
                                "E0608",
                                format!("cannot index into non-array type {}", self.types.display(cur_ty)),
                                st.span,
                            );
                            cur_ty = TypeInterner::ERROR;
                        }
                    }

                    let rhs_hir = self.check_expr(*value, Some(cur_ty));
                    self.check_move_transfer(&rhs_hir, "assignment");
                    if !fields.is_empty() && self.types.flags(cur_ty).has(TypeFlags::NEEDS_DROP) {
                        if !self.initialized.contains(&lid) {
                            self.diags.error("E0381", "initialize the owner before replacing a field", st.span);
                        }
                        if self.moved.contains(&lid) {
                            self.diags.error("E0401", "cannot replace a field of a moved value", st.span);
                        }
                    }
                    let final_val = match op {
                        AssignOp::Assign => {
                            self.expect_ty(cur_ty, rhs_hir.ty, rhs_hir.span);
                            rhs_hir
                        }
                        _ => {
                            let bin_op = match op {
                                AssignOp::Add => BinOp::Add,
                                AssignOp::Sub => BinOp::Sub,
                                AssignOp::Mul => BinOp::Mul,
                                AssignOp::Div => BinOp::Div,
                                AssignOp::Rem => BinOp::Rem,
                                AssignOp::BitAnd => BinOp::BitAnd,
                                AssignOp::BitOr => BinOp::BitOr,
                                AssignOp::BitXor => BinOp::BitXor,
                                AssignOp::Shl => BinOp::Shl,
                                AssignOp::Shr => BinOp::Shr,
                                AssignOp::Assign => unreachable!(),
                            };
                            self.check_binary_types(bin_op, lhs_expr, rhs_hir, st.span)
                        }
                    };
                    if fields.is_empty() && idx_hir_opt.is_none() {
                        let derived = expr_derived_from_local(&final_val, &self.locals);
                        self.locals[lid.0 as usize].derived_from_local |= derived;
                        self.initialized.insert(lid);
                        self.moved.remove(&lid);
                    }
                    stmts.push(HirStmt::Assign {
                        local: lid,
                        field_path,
                        index: idx_hir_opt,
                        value: final_val,
                        span: st.span,
                    });
                }
                StmtKind::DerefAssign { ptr, op, value } => {
                    if !self.in_unsafe {
                        self.diags.error(
                            "E0133",
                            "dereference of raw pointer requires `unsafe` block",
                            st.span,
                        );
                    }
                    let ptr_hir = self.check_expr(*ptr, None);
                    let (elem, mutable) = match self.types.kind(ptr_hir.ty).clone() {
                        TypeKind::RawPtr { mutable, inner } => (inner, mutable),
                        _ => {
                            if ptr_hir.ty != TypeInterner::ERROR {
                                self.diags.error(
                                    "E0614",
                                    format!("type {} cannot be dereferenced", self.types.display(ptr_hir.ty)),
                                    st.span,
                                );
                            }
                            let _ = self.check_expr(*value, None);
                            continue;
                        }
                    };
                    if !mutable {
                        self.diags.error(
                            "E0384",
                            "cannot write through immutable `*const T` raw pointer (use `*mut T`)",
                            st.span,
                        );
                    }
                    let rhs_hir = self.check_expr(*value, Some(elem));
                    let final_val = match op {
                        AssignOp::Assign => {
                            self.expect_ty(elem, rhs_hir.ty, rhs_hir.span);
                            if !matches!(rhs_hir.kind, HirExprKind::Unary { op: UnaryOp::Move, .. }) {
                                self.check_move_transfer(&rhs_hir, "pointer assignment");
                            }
                            rhs_hir
                        }
                        _ => {
                            let bin_op = match op {
                                AssignOp::Add => BinOp::Add,
                                AssignOp::Sub => BinOp::Sub,
                                AssignOp::Mul => BinOp::Mul,
                                AssignOp::Div => BinOp::Div,
                                AssignOp::Rem => BinOp::Rem,
                                AssignOp::BitAnd => BinOp::BitAnd,
                                AssignOp::BitOr => BinOp::BitOr,
                                AssignOp::BitXor => BinOp::BitXor,
                                AssignOp::Shl => BinOp::Shl,
                                AssignOp::Shr => BinOp::Shr,
                                AssignOp::Assign => unreachable!(),
                            };
                            let lhs_deref = HirExpr {
                                kind: HirExprKind::PtrDeref {
                                    ptr: Box::new(ptr_hir.clone()),
                                    elem,
                                },
                                ty: elem,
                                span: st.span,
                            };
                            self.check_binary_types(bin_op, lhs_deref, rhs_hir, st.span)
                        }
                    };
                    stmts.push(HirStmt::Expr(HirExpr {
                        kind: HirExprKind::PtrStore {
                            ptr: Box::new(ptr_hir),
                            elem,
                            value: Box::new(final_val),
                        },
                        ty: TypeInterner::UNIT,
                        span: st.span,
                    }));
                }
                StmtKind::Expr(eid) => {
                    let e = self.check_expr(*eid, None);
                    if e.ty == TypeInterner::NEVER {
                        diverged = true;
                    }
                    if self.types.flags(e.ty).has(TypeFlags::NEEDS_DROP)
                        && !matches!(e.kind, HirExprKind::Local(_) | HirExprKind::Field { .. } | HirExprKind::Index { .. })
                    {
                        // Discarded owned results such as input() still need Drop.
                        self.temp(e, &mut stmts);
                    } else {
                        stmts.push(HirStmt::Expr(e));
                    }
                }
                StmtKind::Return(val_opt) => {
                    let val_hir = val_opt.map(|eid| {
                        let exp = if self.infer_ret { self.inferred_ret } else { Some(self.ret_ty) };
                        let e = self.check_expr(eid, exp);
                        if self.infer_ret {
                            if e.ty != TypeInterner::NEVER && e.ty != TypeInterner::ERROR {
                                if let Some(prev) = self.inferred_ret {
                                    self.expect_ty(prev, e.ty, e.span);
                                } else {
                                    self.inferred_ret = Some(e.ty);
                                }
                            }
                        } else {
                            self.expect_ty(self.ret_ty, e.ty, e.span);
                        }
                        self.check_move_transfer(&e, "return");
                        if self.types.flags(e.ty).has(TypeFlags::IS_NON_ESCAPING)
                            && expr_derived_from_local(&e, &self.locals)
                        {
                            self.diags.error(
                                "E0411",
                                "projection escapes local owner: cannot return view of local variable (ADR-006)",
                                e.span,
                            );
                        }
                        e
                    });
                    if val_hir.is_none()
                        && self.ret_ty != TypeInterner::UNIT
                        && self.ret_ty != TypeInterner::ERROR
                    {
                        self.diags.error(
                            "E0308",
                            format!(
                                "missing return value: expected {}",
                                self.types.display(self.ret_ty)
                            ),
                            st.span,
                        );
                    }
                    diverged = true;
                    stmts.push(HirStmt::Return(val_hir, st.span));
                }
                StmtKind::Break => {
                    if self.loop_depth == 0 {
                        self.diags.error("E0268", "`break` outside of loop", st.span);
                    }
                    if let Some(breaks) = self.loop_breaks.last_mut() {
                        breaks.push(self.initialized.clone());
                    }
                    diverged = true;
                    stmts.push(HirStmt::Break(st.span));
                }
                StmtKind::Continue => {
                    if self.loop_depth == 0 {
                        self.diags.error("E0268", "`continue` outside of loop", st.span);
                    }
                    diverged = true;
                    stmts.push(HirStmt::Continue(st.span));
                }
            }
        }

        let tail = b.tail.map(|eid| Box::new(self.check_expr(eid, expected_tail)));
        let ty = if let Some(t) = &tail {
            t.ty
        } else if diverged {
            TypeInterner::NEVER
        } else {
            TypeInterner::UNIT
        };

        self.scopes.pop();
        HirBlock { stmts, tail, ty }
    }

    fn check_visible(&mut self, is_pub: bool, def_file: FileId, kind: &str, name: &str, sp: Span) {
        if def_file != self.file && !is_pub && !(self.prelude_files.contains(&def_file) && self.prelude_files.contains(&self.file)) {
            self.diags.error("E0603", format!("{kind} '{name}' is private"), sp);
        }
    }

    fn check_type_visible(&mut self, ty: TypeId, sp: Span) {
        if self.is_mono_instance || Some(ty) == self.types.string || self.types.is_grow(ty) {
            return;
        }
        match self.types.kind(ty).clone() {
            TypeKind::Struct(sid) => {
                let s = &self.structs[sid.0 as usize];
                let (p, f, n) = (s.is_pub, s.file, s.name_str.clone());
                self.check_visible(p, f, "struct", &n, sp);
            }
            TypeKind::Enum(eid) => {
                let e = &self.enums[eid.0 as usize];
                let (p, f, n) = (e.is_pub, e.file, e.name_str.clone());
                self.check_visible(p, f, "enum", &n, sp);
            }
            TypeKind::Array { elem, .. } | TypeKind::GrowArray { elem } | TypeKind::Slice { elem, .. } | TypeKind::RawPtr { inner: elem, .. } => {
                self.check_type_visible(elem, sp);
            }
            _ => {}
        }
    }

    fn check_loop_carried_moves(&mut self, before_init: &HashSet<LocalId>, before_moved: &HashSet<LocalId>, sp: Span) {
        for &lid in &self.moved {
            if before_init.contains(&lid) && !before_moved.contains(&lid) {
                let name = self.interner.get(self.locals[lid.0 as usize].name).to_owned();
                self.diags.error(
                    "E0401",
                    format!("use of moved variable '{name}' across loop iterations"),
                    sp,
                );
            }
        }
    }

    fn check_expr_struct_lit_fields(&mut self, sid: StructId, fields: &[FieldInit], sp: Span) -> HirExpr {
        let s_pub = self.structs[sid.0 as usize].is_pub;
        let s_file = self.structs[sid.0 as usize].file;
        let s_name = self.structs[sid.0 as usize].name_str.clone();
        self.check_visible(s_pub, s_file, "struct", &s_name, sp);
        let sdef = &self.structs[sid.0 as usize];
        let mut ordered: Vec<Option<HirExpr>> = vec![None; sdef.fields.len()];
        for fi in fields {
            if let Some((idx, fdef)) = sdef.fields.iter().enumerate().find(|(_, f)| f.name == fi.name) {
                let both_prelude = self.prelude_files.contains(&s_file) && self.prelude_files.contains(&self.file);
                if !fdef.is_pub && s_file != self.file && !both_prelude {
                    self.diags.error(
                        "E0451",
                        format!("field '{}' of struct '{}' is private", fdef.name_str, sdef.name_str),
                        fi.span,
                    );
                }
                if ordered[idx].is_some() {
                    self.diags.error(
                        "E0062",
                        format!("field '{}' specified more than once", fdef.name_str),
                        fi.span,
                    );
                }
                let val = self.check_expr(fi.expr, Some(fdef.ty));
                self.expect_ty(fdef.ty, val.ty, fi.span);
                let val = self.own_string(val);
                self.check_move_transfer(&val, "struct field");
                ordered[idx] = Some(val);
            } else {
                self.diags.error(
                    "E0560",
                    format!(
                        "struct '{}' has no field '{}'",
                        sdef.name_str,
                        self.interner.get(fi.name)
                    ),
                    fi.span,
                );
            }
        }
        let mut out_fields = Vec::with_capacity(sdef.fields.len());
        for (idx, slot) in ordered.into_iter().enumerate() {
            if let Some(expr) = slot {
                out_fields.push(expr);
            } else if let Some(default_eid) = sdef.fields[idx].default {
                // ADR-017 §10: a field omitted from the initializer falls back
                // to its declared default (`int health = 100`).
                let fty = sdef.fields[idx].ty;
                let val = self.check_expr(default_eid, Some(fty));
                self.expect_ty(fty, val.ty, sp);
                let val = self.own_string(val);
                self.check_move_transfer(&val, "field default");
                out_fields.push(val);
            } else {
                self.diags.error(
                    "E0063",
                    format!(
                        "missing field '{}' in initializer of '{}'",
                        sdef.fields[idx].name_str, sdef.name_str
                    ),
                    sp,
                );
                out_fields.push(HirExpr {
                    kind: HirExprKind::Error,
                    ty: sdef.fields[idx].ty,
                    span: sp,
                });
            }
        }
        let sdef = &self.structs[sid.0 as usize];
        HirExpr {
            kind: HirExprKind::StructLit {
                struct_id: sid,
                fields: out_fields,
            },
            ty: sdef.ty_id,
            span: sp,
        }
    }

    fn check_expr(&mut self, eid: ExprId, expected: Option<TypeId>) -> HirExpr {
        let e = &self.ast.exprs[eid.0 as usize];
        let sp = e.span;
        match &e.kind {
            ExprKind::IntLit(val, suf) => {
                let ty = if let Some(suf_sym) = suf {
                    let s = self.interner.get(*suf_sym);
                    match self.types.by_name(s) {
                        Some(t) if self.types.is_int(t) => t,
                        _ => {
                            self.diags.error("E0308", format!("invalid integer suffix '{s}'"), sp);
                            TypeInterner::ERROR
                        }
                    }
                } else if let Some(exp) = expected {
                    if self.types.is_int(exp) { exp } else { TypeInterner::I32 }
                } else {
                    TypeInterner::I32
                };
                if ty != TypeInterner::ERROR && !int_fits_type(*val, self.types.kind(ty)) {
                    self.diags.error(
                        "E0008",
                        format!("integer literal {val} out of range for {}", self.types.display(ty)),
                        sp,
                    );
                }
                HirExpr {
                    kind: HirExprKind::IntLit(*val),
                    ty,
                    span: sp,
                }
            }
            ExprKind::FloatLit(val, suf) => {
                let ty = if let Some(suf_sym) = suf {
                    match self.interner.get(*suf_sym) {
                        "f32" => TypeInterner::F32,
                        "f64" => TypeInterner::F64,
                        other => {
                            self.diags.error("E0308", format!("invalid float suffix '{other}'"), sp);
                            TypeInterner::ERROR
                        }
                    }
                } else if let Some(exp) = expected {
                    if self.types.is_float(exp) { exp } else { TypeInterner::F64 }
                } else {
                    TypeInterner::F64
                };
                HirExpr {
                    kind: HirExprKind::FloatLit(*val),
                    ty,
                    span: sp,
                }
            }
            ExprKind::BoolLit(b) => HirExpr {
                kind: HirExprKind::BoolLit(*b),
                ty: TypeInterner::BOOL,
                span: sp,
            },
            ExprKind::CharLit(c) => HirExpr {
                kind: HirExprKind::CharLit(*c),
                ty: TypeInterner::CHAR,
                span: sp,
            },
            ExprKind::StrLit(sym) => {
                let raw = self.interner.get(*sym);
                match artha_syntax::lexer::decode_str_literal(raw) {
                    Ok(bytes) => self.bytes(bytes, expected, sp),
                    Err(msg) => {
                        self.diags.error("E0009", msg, sp);
                        HirExpr {
                            kind: HirExprKind::Error,
                            ty: TypeInterner::ERROR,
                            span: sp,
                        }
                    }
                }
            }
            ExprKind::InterpStr(parts) => {
                let has_expr = parts.iter().any(|p| matches!(p, InterpPart::Expr(_)));
                if !has_expr {
                    let mut bytes = Vec::new();
                    for part in parts {
                        if let InterpPart::Lit(b) = part {
                            bytes.extend_from_slice(b);
                        }
                    }
                    return self.bytes(bytes, expected, sp);
                }
                self.interp_to_string(parts, sp)
            }
            ExprKind::MapLit(pairs) => {
                // ADR-017 §17/§25 Phase C: `Map[K, V]` is not implemented yet.
                for (k, v) in pairs {
                    let _ = self.check_expr(*k, None);
                    let _ = self.check_expr(*v, None);
                }
                self.diags.error(
                    "E0412",
                    "map literals are not yet implemented (ADR-017 Phase C: `Map[K, V]`)",
                    sp,
                );
                HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp }
            }
            ExprKind::UnitLit => HirExpr {
                kind: HirExprKind::UnitLit,
                ty: TypeInterner::UNIT,
                span: sp,
            },
            ExprKind::Ident(sym) => {
                if let Some(lid) = self.lookup_local(*sym) {
                    if !self.initialized.contains(&lid) {
                        self.diags.error(
                            "E0381",
                            format!("use of possibly uninitialized variable '{}'", self.interner.get(*sym)),
                            sp,
                        );
                    }
                    if self.moved.contains(&lid) {
                        self.diags.error(
                            "E0401",
                            format!("use of moved variable '{}'", self.interner.get(*sym)),
                            sp,
                        );
                    }
                    return HirExpr {
                        kind: HirExprKind::Local(lid),
                        ty: self.locals[lid.0 as usize].ty,
                        span: sp,
                    };
                }
                match self.mod_env.lookup_const(self.file, *sym) {
                    modules::Lookup::Found((cty, cval)) => {
                        return const_val_to_hir(&cval, cty, sp);
                    }
                    res @ (modules::Lookup::Private(_) | modules::Lookup::Ambiguous(_)) => {
                        let cname = self.interner.get(*sym).to_owned();
                        modules::report_lookup_err(self.diags, "const", &cname, sp, &res);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    modules::Lookup::Missing => {}
                }
                self.diags.error(
                    "E0425",
                    format!("cannot find variable '{}'", self.interner.get(*sym)),
                    sp,
                );
                HirExpr {
                    kind: HirExprKind::Error,
                    ty: TypeInterner::ERROR,
                    span: sp,
                }
            }
            ExprKind::GenericRef { name, .. } => {
                self.diags.error(
                    "E0107",
                    format!("unresolved generic reference '{}'", self.interner.get(*name)),
                    sp,
                );
                HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp }
            }
            ExprKind::StructLit { name, fields, .. } => {
                let sid = match self.mod_env.lookup_struct(self.file, *name) {
                    modules::Lookup::Found(sid) => sid,
                    modules::Lookup::Private(_) => {
                        self.diags.error("E0603", format!("struct '{}' is private", self.interner.get(*name)), sp);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    modules::Lookup::Ambiguous(_) => {
                        self.diags.error("E0659", format!("ambiguous struct '{}': imported from multiple modules", self.interner.get(*name)), sp);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    modules::Lookup::Missing => {
                        self.diags.error(
                            "E0422",
                            format!("unknown struct '{}'", self.interner.get(*name)),
                            sp,
                        );
                        return HirExpr {
                            kind: HirExprKind::Error,
                            ty: TypeInterner::ERROR,
                            span: sp,
                        };
                    }
                };
                self.check_expr_struct_lit_fields(sid, fields, sp)
            }
            ExprKind::Field { base, field } => {
                // Unit enum variant syntax: `Enum.Variant`
                if let ExprKind::Ident(ename) = self.ast.exprs[base.0 as usize].kind {
                    if self.lookup_local(ename).is_none() {
                        if let Some(&target_file) = self.mod_env.aliases.get(&(self.file, ename)) {
                            let cname = self.interner.get(*field).to_owned();
                            match self.mod_env.lookup_alias_const(target_file, *field) {
                                modules::Lookup::Found((cty, cval)) => {
                                    return const_val_to_hir(&cval, cty, sp);
                                }
                                modules::Lookup::Private(_) => {
                                    self.diags.error("E0603", format!("const '{cname}' is private"), sp);
                                }
                                _ => {
                                    self.diags.error(
                                        "E0425",
                                        format!("cannot find '{cname}' in module '{}'", self.interner.get(ename)),
                                        sp,
                                    );
                                }
                            }
                            return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                        }
                        if let modules::Lookup::Found(eid) = self.mod_env.lookup_enum(self.file, ename) {
                            let edef = &self.enums[eid.0 as usize];
                            let (e_pub, e_file, e_name) = (edef.is_pub, edef.file, edef.name_str.clone());
                            if let Some((vidx, vd)) = edef.variants.iter().enumerate().find(|(_, v)| v.name == *field) {
                                self.check_visible(e_pub, e_file, "enum", &e_name, sp);
                                if !vd.fields.is_empty() {
                                    self.diags.error(
                                        "E0061",
                                        format!("enum variant '{}.{}' requires {} argument(s)", edef.name_str, vd.name_str, vd.fields.len()),
                                        sp,
                                    );
                                }
                                return HirExpr {
                                    kind: HirExprKind::EnumLit {
                                        enum_id: eid,
                                        variant_idx: vidx as u32,
                                        fields: Vec::new(),
                                    },
                                    ty: edef.ty_id,
                                    span: sp,
                                };
                            } else {
                                self.diags.error(
                                    "E0599",
                                    format!("no variant '{}' in enum '{}'", self.interner.get(*field), edef.name_str),
                                    sp,
                                );
                                return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                            }
                        }
                    }
                }
                let b = self.check_expr(*base, None);
                if let Some((_elem, suf)) = self.types.grow_info(b.ty).map(|(e, s)| (e, s.to_owned())) {
                    if self.interner.get(*field) == "length" {
                        return self.builtin(&format!("$length__{suf}"), vec![b], sp);
                    }
                }
                if self.interner.get(*field) == "length" {
                    if let TypeKind::Array { len, .. } = self.types.kind(b.ty).clone() {
                        let ret_ty = expected.filter(|t| self.types.is_int(*t)).unwrap_or(TypeInterner::I32);
                        return HirExpr { kind: HirExprKind::IntLit(len as u128), ty: ret_ty, span: sp };
                    }
                    if let TypeKind::Slice { .. } = self.types.kind(b.ty).clone() {
                        return HirExpr {
                            kind: HirExprKind::SliceLen { slice: Box::new(b) },
                            ty: TypeInterner::USIZE,
                            span: sp,
                        };
                    }
                }
                if let TypeKind::Struct(sid) = self.types.kind(b.ty).clone() {
                    let sdef = &self.structs[sid.0 as usize];
                    let s_file = sdef.file;
                    if let Some((fidx, fd)) = sdef.fields.iter().enumerate().find(|(_, f)| f.name == *field) {
                        if !fd.is_pub && s_file != self.file {
                            self.diags.error(
                                "E0616",
                                format!("field '{}' of struct '{}' is private", fd.name_str, sdef.name_str),
                                sp,
                            );
                        }
                        HirExpr {
                            kind: HirExprKind::Field {
                                base: Box::new(b),
                                struct_id: sid,
                                field_idx: fidx,
                            },
                            ty: fd.ty,
                            span: sp,
                        }
                    } else {
                        self.diags.error(
                            "E0609",
                            format!(
                                "no field '{}' on struct '{}'",
                                self.interner.get(*field),
                                sdef.name_str
                            ),
                            sp,
                        );
                        HirExpr {
                            kind: HirExprKind::Error,
                            ty: TypeInterner::ERROR,
                            span: sp,
                        }
                    }
                } else {
                    if b.ty != TypeInterner::ERROR {
                        self.diags.error(
                            "E0609",
                            format!(
                                "cannot access field '{}' on non-struct {}",
                                self.interner.get(*field),
                                self.types.display(b.ty)
                            ),
                            sp,
                        );
                    }
                    HirExpr {
                        kind: HirExprKind::Error,
                        ty: TypeInterner::ERROR,
                        span: sp,
                    }
                }
            }
            ExprKind::Try(inner_eid) => {
                let scrut = self.check_expr(*inner_eid, None);
                if scrut.ty == TypeInterner::ERROR {
                    return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                }
                let (in_eid, ret_eid) = match (self.types.kind(scrut.ty).clone(), self.types.kind(self.ret_ty).clone()) {
                    (TypeKind::Enum(ie), TypeKind::Enum(re)) => (ie, re),
                    (TypeKind::Enum(_), _) => {
                        self.diags.rich(
                            "E0308",
                            "`try` requires enclosing function to return `Result` or `Option`",
                            format!("This function returns {}, which cannot propagate errors from {}.", self.types.display(self.ret_ty), self.types.display(scrut.ty)),
                            Some("Change the function return type to `Result[T, E]` or `Option[T]`.".to_owned()),
                            sp,
                        );
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    _ => {
                        self.diags.rich(
                            "E0308",
                            "`try` expects a `Result` or `Option` expression",
                            format!("Found {}, which cannot be propagated with `try`.", self.types.display(scrut.ty)),
                            Some("Only `Result[T, E]` and `Option[T]` values support prefix `try`.".to_owned()),
                            sp,
                        );
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                };
                let in_name = self.enums[in_eid.0 as usize].name;
                let ret_name = self.enums[ret_eid.0 as usize].name;
                let in_base = self.enum_base_names.get(&in_name).map(|s| self.interner.get(*s)).unwrap_or("");
                let ret_base = self.enum_base_names.get(&ret_name).map(|s| self.interner.get(*s)).unwrap_or("");

                if in_base == "Result" && ret_base == "Result" {
                    let in_vs = self.enums[in_eid.0 as usize].variants.clone();
                    let ret_vs = self.enums[ret_eid.0 as usize].variants.clone();
                    let (Some((ok_vi, ok_vd)), Some((err_vi, err_vd))) = (
                        in_vs.iter().enumerate().find(|(_, v)| v.name_str == "Ok"),
                        in_vs.iter().enumerate().find(|(_, v)| v.name_str == "Err"),
                    ) else {
                        self.diags.error("E0308", "`try` on Result missing Ok/Err variants", sp);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    };
                    let Some((ret_err_vi, ret_err_vd)) = ret_vs.iter().enumerate().find(|(_, v)| v.name_str == "Err") else {
                        self.diags.error("E0308", "enclosing Result return type missing Err variant", sp);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    };
                    let ok_ty = ok_vd.fields.first().copied().unwrap_or(TypeInterner::UNIT);
                    let in_err_ty = err_vd.fields.first().copied().unwrap_or(TypeInterner::UNIT);
                    let ret_err_ty = ret_err_vd.fields.first().copied().unwrap_or(TypeInterner::UNIT);
                    if in_err_ty != ret_err_ty {
                        self.diags.rich(
                            "E0308",
                            "Mismatched error type in `try`",
                            format!(
                                "`try` produces error type {}, but enclosing function returns error type {}.",
                                self.types.display(in_err_ty),
                                self.types.display(ret_err_ty),
                            ),
                            Some("Match on the `Result` and convert the error explicitly.".to_owned()),
                            sp,
                        );
                        return HirExpr { kind: HirExprKind::Error, ty: ok_ty, span: sp };
                    }
                    let ok_lid = self.add_local(self.temp_name, ok_ty, true, false, sp);
                    let err_lid = self.add_local(self.temp_name, in_err_ty, true, false, sp);
                    let ok_arm = HirMatchArm {
                        pat: HirPattern::Variant {
                            enum_id: in_eid,
                            variant_idx: ok_vi as u32,
                            bindings: vec![Some(ok_lid)],
                        },
                        body: HirBlock {
                            stmts: Vec::new(),
                            tail: Some(Box::new(HirExpr {
                                kind: HirExprKind::Unary {
                                    op: UnaryOp::Move,
                                    expr: Box::new(HirExpr {
                                        kind: HirExprKind::Local(ok_lid),
                                        ty: ok_ty,
                                        span: sp,
                                    }),
                                },
                                ty: ok_ty,
                                span: sp,
                            })),
                            ty: ok_ty,
                        },
                    };
                    let err_val = HirExpr {
                        kind: HirExprKind::Unary {
                            op: UnaryOp::Move,
                            expr: Box::new(HirExpr {
                                kind: HirExprKind::Local(err_lid),
                                ty: in_err_ty,
                                span: sp,
                            }),
                        },
                        ty: in_err_ty,
                        span: sp,
                    };
                    let ret_err_lit = HirExpr {
                        kind: HirExprKind::EnumLit {
                            enum_id: ret_eid,
                            variant_idx: ret_err_vi as u32,
                            fields: vec![err_val],
                        },
                        ty: self.ret_ty,
                        span: sp,
                    };
                    let err_arm = HirMatchArm {
                        pat: HirPattern::Variant {
                            enum_id: in_eid,
                            variant_idx: err_vi as u32,
                            bindings: vec![Some(err_lid)],
                        },
                        body: HirBlock {
                            stmts: vec![HirStmt::Return(Some(ret_err_lit), sp)],
                            tail: None,
                            ty: TypeInterner::NEVER,
                        },
                    };
                    HirExpr {
                        kind: HirExprKind::Match {
                            scrutinee: Box::new(scrut),
                            arms: vec![ok_arm, err_arm],
                        },
                        ty: ok_ty,
                        span: sp,
                    }
                } else if in_base == "Option" && ret_base == "Option" {
                    let in_vs = self.enums[in_eid.0 as usize].variants.clone();
                    let ret_vs = self.enums[ret_eid.0 as usize].variants.clone();
                    let (Some((some_vi, some_vd)), Some((none_vi, _))) = (
                        in_vs.iter().enumerate().find(|(_, v)| v.name_str == "Some"),
                        in_vs.iter().enumerate().find(|(_, v)| v.name_str == "None"),
                    ) else {
                        self.diags.error("E0308", "`try` on Option missing Some/None variants", sp);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    };
                    let Some((ret_none_vi, _)) = ret_vs.iter().enumerate().find(|(_, v)| v.name_str == "None") else {
                        self.diags.error("E0308", "enclosing Option return type missing None variant", sp);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    };
                    let some_ty = some_vd.fields.first().copied().unwrap_or(TypeInterner::UNIT);
                    let some_lid = self.add_local(self.temp_name, some_ty, true, false, sp);
                    let some_arm = HirMatchArm {
                        pat: HirPattern::Variant {
                            enum_id: in_eid,
                            variant_idx: some_vi as u32,
                            bindings: vec![Some(some_lid)],
                        },
                        body: HirBlock {
                            stmts: Vec::new(),
                            tail: Some(Box::new(HirExpr {
                                kind: HirExprKind::Unary {
                                    op: UnaryOp::Move,
                                    expr: Box::new(HirExpr {
                                        kind: HirExprKind::Local(some_lid),
                                        ty: some_ty,
                                        span: sp,
                                    }),
                                },
                                ty: some_ty,
                                span: sp,
                            })),
                            ty: some_ty,
                        },
                    };
                    let none_arm = HirMatchArm {
                        pat: HirPattern::Variant {
                            enum_id: in_eid,
                            variant_idx: none_vi as u32,
                            bindings: Vec::new(),
                        },
                        body: HirBlock {
                            stmts: vec![HirStmt::Return(
                                Some(HirExpr {
                                    kind: HirExprKind::EnumLit {
                                        enum_id: ret_eid,
                                        variant_idx: ret_none_vi as u32,
                                        fields: Vec::new(),
                                    },
                                    ty: self.ret_ty,
                                    span: sp,
                                }),
                                sp,
                            )],
                            tail: None,
                            ty: TypeInterner::NEVER,
                        },
                    };
                    HirExpr {
                        kind: HirExprKind::Match {
                            scrutinee: Box::new(scrut),
                            arms: vec![some_arm, none_arm],
                        },
                        ty: some_ty,
                        span: sp,
                    }
                } else {
                    self.diags.rich(
                        "E0308",
                        "Incompatible `try` and return types",
                        format!(
                            "Cannot propagate {} in a function returning {}.",
                            self.types.display(scrut.ty),
                            self.types.display(self.ret_ty),
                        ),
                        Some("Use `Result` inside `Result`-returning functions and `Option` inside `Option`-returning functions.".to_owned()),
                        sp,
                    );
                    HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp }
                }
            }
            ExprKind::Unary { op, expr } => {
                // Fold negated integer literals so `i8::MIN`/`i16::MIN`/`i32::MIN`/`i64::MIN` are accepted.
                if *op == UnaryOp::Neg {
                    if let ExprKind::IntLit(val, suf) = self.ast.exprs[expr.0 as usize].kind.clone() {
                        let ty = if let Some(suf_sym) = suf {
                            let s = self.interner.get(suf_sym);
                            match self.types.by_name(s) {
                                Some(t) if self.types.is_signed_int(t) => t,
                                _ => {
                                    self.diags.error("E0600", format!("cannot apply unary `-` to integer suffix '{s}'"), sp);
                                    TypeInterner::ERROR
                                }
                            }
                        } else if let Some(exp) = expected {
                            if self.types.is_signed_int(exp) { exp } else { TypeInterner::I32 }
                        } else {
                            TypeInterner::I32
                        };
                        if ty != TypeInterner::ERROR && !int_fits_neg_type(val, self.types.kind(ty)) {
                            self.diags.error(
                                "E0008",
                                format!("integer literal -{val} out of range for {}", self.types.display(ty)),
                                sp,
                            );
                        }
                        return HirExpr {
                            kind: HirExprKind::IntLit(0u128.wrapping_sub(val)),
                            ty,
                            span: sp,
                        };
                    }
                }
                let inner = self.check_expr(*expr, expected);
                match op {
                    UnaryOp::Neg => {
                        if !self.types.is_signed_int(inner.ty)
                            && !self.types.is_float(inner.ty)
                            && inner.ty != TypeInterner::ERROR
                        {
                            self.diags.error(
                                "E0600",
                                format!("cannot apply unary `-` to {}", self.types.display(inner.ty)),
                                sp,
                            );
                        }
                        let ty = inner.ty;
                        HirExpr {
                            kind: HirExprKind::Unary { op: *op, expr: Box::new(inner) },
                            ty,
                            span: sp,
                        }
                    }
                    UnaryOp::Not => {
                        if inner.ty != TypeInterner::BOOL
                            && !self.types.is_int(inner.ty)
                            && inner.ty != TypeInterner::ERROR
                        {
                            self.diags.error(
                                "E0600",
                                format!("cannot apply `!` to {}", self.types.display(inner.ty)),
                                sp,
                            );
                        }
                        let ty = inner.ty;
                        HirExpr {
                            kind: HirExprKind::Unary { op: *op, expr: Box::new(inner) },
                            ty,
                            span: sp,
                        }
                    }
                    UnaryOp::Move => {
                        self.record_move(&inner);
                        let ty = inner.ty;
                        HirExpr {
                            kind: HirExprKind::Unary { op: UnaryOp::Move, expr: Box::new(inner) },
                            ty,
                            span: sp,
                        }
                    }
                    UnaryOp::Deref => {
                        if !self.in_unsafe {
                            self.diags.error(
                                "E0133",
                                "dereference of raw pointer requires `unsafe` block",
                                sp,
                            );
                        }
                        match self.types.kind(inner.ty).clone() {
                            TypeKind::RawPtr { inner: elem, .. } => {
                                if !self.types.flags(elem).has(TypeFlags::IS_COPY) && elem != TypeInterner::ERROR {
                                    let msg = format!(
                                        "cannot implicitly copy non-Copy value of type {} through raw pointer dereference; use unsafe `ptr_read::[T](ptr)` to transfer ownership",
                                        self.types.display(elem)
                                    );
                                    if self.is_mono_instance {
                                        self.deferred_errors.push(("E0401", msg, sp));
                                    } else {
                                        self.diags.error("E0401", msg, sp);
                                    }
                                }
                                HirExpr {
                                    kind: HirExprKind::PtrDeref {
                                        ptr: Box::new(inner),
                                        elem,
                                    },
                                    ty: elem,
                                    span: sp,
                                }
                            }
                            _ => {
                                if inner.ty != TypeInterner::ERROR {
                                    self.diags.error(
                                        "E0614",
                                        format!("type {} cannot be dereferenced", self.types.display(inner.ty)),
                                        sp,
                                    );
                                }
                                HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp }
                            }
                        }
                    }
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let lhs_hint = if matches!(op, BinOp::And | BinOp::Or) {
                    Some(TypeInterner::BOOL)
                } else if matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr
                ) {
                    expected
                } else {
                    None
                };
                let l = self.check_expr(*lhs, lhs_hint);
                let r_hint = if matches!(op, BinOp::And | BinOp::Or) {
                    Some(TypeInterner::BOOL)
                } else if self.types.is_int(l.ty) || self.types.is_float(l.ty) {
                    Some(l.ty)
                } else if Some(l.ty) == self.types.string && matches!(op, BinOp::Add | BinOp::Eq | BinOp::Ne) {
                    self.types.string
                } else {
                    None
                };
                let r = self.check_expr(*rhs, r_hint);
                self.check_binary_types(*op, l, r, sp)
            }
            ExprKind::Cast { expr, ty } => {
                let inner = self.check_expr(*expr, None);
                let to = resolve_type_ast(self.ast, *ty, self.interner, self.types, self.mod_env, self.diags);
                let from_ptr = matches!(self.types.kind(inner.ty), TypeKind::RawPtr { .. });
                let to_ptr = matches!(self.types.kind(to), TypeKind::RawPtr { .. });
                let ok = inner.ty == to
                    || inner.ty == TypeInterner::ERROR
                    || to == TypeInterner::ERROR
                    || (self.types.is_int(inner.ty) && self.types.is_int(to))
                    || (self.types.is_int(inner.ty) && self.types.is_float(to))
                    || (self.types.is_float(inner.ty) && self.types.is_int(to))
                    || (self.types.is_float(inner.ty) && self.types.is_float(to))
                    || (inner.ty == TypeInterner::BOOL && self.types.is_int(to))
                    || (inner.ty == TypeInterner::CHAR && self.types.is_int(to))
                    || (self.types.is_int(inner.ty) && to == TypeInterner::CHAR)
                    || (from_ptr && to_ptr)
                    || (from_ptr && self.types.is_int(to))
                    || (self.types.is_int(inner.ty) && to_ptr);
                if !ok {
                    self.diags.error(
                        "E0605",
                        format!(
                            "invalid cast from {} to {}",
                            self.types.display(inner.ty),
                            self.types.display(to)
                        ),
                        sp,
                    );
                }
                HirExpr {
                    kind: HirExprKind::Cast { expr: Box::new(inner), to },
                    ty: to,
                    span: sp,
                }
            }
            ExprKind::ArrayLit(elems) => {
                if let Some(exp) = expected {
                    if let Some((elem_ty, suf)) = self.types.grow_info(exp).map(|(e, s)| (e, s.to_owned())) {
                        return self.grow_array_lit(elem_ty, &suf, elems, sp);
                    }
                }
                let elem_hint = expected.and_then(|t| match self.types.kind(t) {
                    TypeKind::Array { elem, .. } => Some(*elem),
                    _ => None,
                });
                let mut h_elems = Vec::with_capacity(elems.len());
                let mut elem_ty = elem_hint;
                for &el in elems {
                    let he = self.check_expr(el, elem_ty);
                    if elem_ty.is_none() {
                        elem_ty = Some(he.ty);
                    } else {
                        self.expect_ty(elem_ty.unwrap(), he.ty, he.span);
                    }
                    if self.types.flags(he.ty).has(TypeFlags::NEEDS_DROP) {
                        self.diags.error("E0099", "fixed arrays of owning elements require array drop support", he.span);
                    }
                    h_elems.push(he);
                }
                let ety = elem_ty.unwrap_or(TypeInterner::ERROR);
                let arr_ty = self.types.intern(TypeKind::Array {
                    elem: ety,
                    len: h_elems.len() as u64,
                });
                HirExpr {
                    kind: HirExprKind::ArrayLit { elem: ety, elems: h_elems },
                    ty: arr_ty,
                    span: sp,
                }
            }
            ExprKind::ArrayRepeat { value, len } => {
                const MAX_ARRAY_LEN: u64 = 1_048_576;
                if *len > MAX_ARRAY_LEN {
                    self.diags.error(
                        "E0080",
                        format!("array repeat length {len} exceeds prototype limit ({MAX_ARRAY_LEN})"),
                        sp,
                    );
                    return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                }
                let elem_hint = expected.and_then(|t| match self.types.kind(t) {
                    TypeKind::Array { elem, .. } => Some(*elem),
                    _ => None,
                });
                let val_h = self.check_expr(*value, elem_hint);
                let ety = val_h.ty;
                if self.types.flags(ety).has(TypeFlags::NEEDS_DROP) {
                    self.diags.error("E0099", "cannot repeat an owning element in a fixed array", val_h.span);
                }
                let mut h_elems = Vec::with_capacity(*len as usize);
                for _ in 0..*len {
                    h_elems.push(val_h.clone());
                }
                let arr_ty = self.types.intern(TypeKind::Array { elem: ety, len: *len });
                HirExpr {
                    kind: HirExprKind::ArrayLit { elem: ety, elems: h_elems },
                    ty: arr_ty,
                    span: sp,
                }
            }
            ExprKind::Index { base, index } => {
                let b = self.check_expr(*base, None);
                let idx = self.check_expr(*index, Some(TypeInterner::I32));
                if !self.types.is_int(idx.ty) && idx.ty != TypeInterner::ERROR {
                    self.diags.error(
                        "E0308",
                        format!("array index must be integer, found {}", self.types.display(idx.ty)),
                        idx.span,
                    );
                }
                if let Some((_, suf)) = self.types.grow_info(b.ty).map(|(e, s)| (e, s.to_owned())) {
                    let idx_i64 = if idx.ty == TypeInterner::I64 || idx.ty == TypeInterner::ERROR {
                        idx
                    } else {
                        let isp = idx.span;
                        HirExpr {
                            kind: HirExprKind::Cast { expr: Box::new(idx), to: TypeInterner::I64 },
                            ty: TypeInterner::I64,
                            span: isp,
                        }
                    };
                    return self.builtin(&format!("$get__{suf}"), vec![b, idx_i64], sp);
                }
                if let TypeKind::Array { elem, len } = self.types.kind(b.ty).clone() {
                    HirExpr {
                        kind: HirExprKind::Index {
                            base: Box::new(b),
                            elem,
                            len,
                            index: Box::new(idx),
                        },
                        ty: elem,
                        span: sp,
                    }
                } else if let TypeKind::Slice { elem, .. } = self.types.kind(b.ty).clone() {
                    HirExpr {
                        kind: HirExprKind::SliceIndex {
                            slice: Box::new(b),
                            elem,
                            index: Box::new(idx),
                        },
                        ty: elem,
                        span: sp,
                    }
                } else {
                    if b.ty != TypeInterner::ERROR {
                        self.diags.error(
                            "E0608",
                            format!("cannot index into non-array type {}", self.types.display(b.ty)),
                            sp,
                        );
                    }
                    HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp }
                }
            }
            ExprKind::MethodCall { receiver, method, args } => {
                // Static associated function, module alias call (`m.fn(...)`), or payload enum variant.
                if let ExprKind::Ident(tname) = self.ast.exprs[receiver.0 as usize].kind {
                    if self.lookup_local(tname).is_none() {
                        if let Some(&target_file) = self.mod_env.aliases.get(&(self.file, tname)) {
                            let mname = self.interner.get(*method).to_owned();
                            match self.mod_env.lookup_alias_fn(target_file, *method) {
                                modules::Lookup::Found(sig) => {
                                    if sig.is_extern_c && !self.in_unsafe {
                                        self.diags.error(
                                            "E0133",
                                            format!("call to extern \"C\" function '{mname}' requires an `unsafe` block"),
                                            sp,
                                        );
                                    }
                                    return self.check_call_with_sig(&sig, args, None, sp, &mname);
                                }
                                modules::Lookup::Private(_) => {
                                    self.diags.error("E0603", format!("function '{mname}' is private"), sp);
                                }
                                _ => {
                                    self.diags.error(
                                        "E0425",
                                        format!("cannot find function '{mname}' in module '{}'", self.interner.get(tname)),
                                        sp,
                                    );
                                }
                            }
                            return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                        }
                        if let modules::Lookup::Found(eid) = self.mod_env.lookup_enum(self.file, tname) {
                            let edef = &self.enums[eid.0 as usize];
                            let mname = self.interner.get(*method);
                            if let Some((vidx, vd)) = edef.variants.iter().enumerate().find(|(_, v)| v.name_str == mname) {
                                let (e_pub, e_file, e_name) = (edef.is_pub, edef.file, edef.name_str.clone());
                                self.check_visible(e_pub, e_file, "enum", &e_name, sp);
                                if args.len() != vd.fields.len() {
                                    self.diags.error(
                                        "E0061",
                                        format!("variant '{}.{}' expects {} arg(s), found {}", edef.name_str, vd.name_str, vd.fields.len(), args.len()),
                                        sp,
                                    );
                                }
                                let mut hfields = Vec::with_capacity(args.len());
                                for (i, a) in args.iter().enumerate() {
                                    let fty = vd.fields.get(i).copied().unwrap_or(TypeInterner::ERROR);
                                    let he = self.check_expr(a.expr, Some(fty));
                                    self.expect_ty(fty, he.ty, a.span);
                                    let is_explicit_move = a.is_move
                                        || matches!(he.kind, HirExprKind::Unary { op: UnaryOp::Move, .. });
                                    if !is_explicit_move {
                                        self.check_move_transfer(&he, "enum payload");
                                    }
                                    let final_he = if a.is_move
                                        && !matches!(he.kind, HirExprKind::Unary { op: UnaryOp::Move, .. })
                                    {
                                        self.record_move(&he);
                                        let hty = he.ty;
                                        HirExpr {
                                            kind: HirExprKind::Unary {
                                                op: UnaryOp::Move,
                                                expr: Box::new(he),
                                            },
                                            ty: hty,
                                            span: a.span,
                                        }
                                    } else {
                                        he
                                    };
                                    hfields.push(final_he);
                                }
                                return HirExpr {
                                    kind: HirExprKind::EnumLit {
                                        enum_id: eid,
                                        variant_idx: vidx as u32,
                                        fields: hfields,
                                    },
                                    ty: edef.ty_id,
                                    span: sp,
                                };
                            }
                            if let Some(sig) = self.enum_methods.get(&(eid, *method)).cloned() {
                                self.check_visible(sig.is_pub, sig.file, "method", mname, sp);
                                return self.check_call_with_sig(&sig, args, None, sp, &format!("{}.{}", edef.name_str, mname));
                            }
                        } else if let modules::Lookup::Found(sid) = self.mod_env.lookup_struct(self.file, tname) {
                            if let Some(sig) = self.struct_methods.get(&(sid, *method)).cloned() {
                                let mn = self.interner.get(*method).to_owned();
                                self.check_visible(sig.is_pub, sig.file, "method", &mn, sp);
                                let label = format!("{}.{}", self.structs[sid.0 as usize].name_str, self.interner.get(*method));
                                return self.check_call_with_sig(&sig, args, None, sp, &label);
                            }
                        }
                    }
                }

                let recv = self.check_expr(*receiver, None);
                let mname = self.interner.get(*method);
                // Inherent instance methods on structs and enums (ADR-016).
                let inherent_sig = match self.types.kind(recv.ty) {
                    TypeKind::Struct(sid) => self.struct_methods.get(&(*sid, *method)).cloned(),
                    TypeKind::Enum(eid) => self.enum_methods.get(&(*eid, *method)).cloned(),
                    _ => None,
                };
                if let Some(sig) = inherent_sig {
                    if mname == "drop" {
                        self.diags.error(
                            "E0040",
                            "explicit call to `drop` is not allowed; values are dropped automatically at scope exit",
                            sp,
                        );
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    let mn = mname.to_owned();
                    self.check_visible(sig.is_pub, sig.file, "method", &mn, sp);
                    let label = format!("{}.{mname}", self.types.display(recv.ty));
                    return self.check_call_with_sig(&sig, args, Some(recv), sp, &label);
                }
                if self.types.is_int(recv.ty)
                    && matches!(
                        mname,
                        "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "wrapping_shl" | "wrapping_shr"
                    )
                {
                    if args.len() != 1 {
                        self.diags.error(
                            "E0061",
                            format!("method `{mname}` expects 1 argument, found {}", args.len()),
                            sp,
                        );
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    let is_shift = matches!(mname, "wrapping_shl" | "wrapping_shr");
                    let rhs_hint = if is_shift { Some(TypeInterner::U32) } else { Some(recv.ty) };
                    let mut rhs = self.check_expr(args[0].expr, rhs_hint);
                    if is_shift {
                        if !self.types.is_int(rhs.ty) && rhs.ty != TypeInterner::ERROR {
                            self.diags.error(
                                "E0308",
                                format!("shift amount must be integer, found {}", self.types.display(rhs.ty)),
                                rhs.span,
                            );
                        } else if rhs.ty != recv.ty && rhs.ty != TypeInterner::ERROR {
                            let rsp = rhs.span;
                            rhs = HirExpr {
                                kind: HirExprKind::Cast { expr: Box::new(rhs), to: recv.ty },
                                ty: recv.ty,
                                span: rsp,
                            };
                        }
                    } else {
                        self.expect_ty(recv.ty, rhs.ty, rhs.span);
                    }
                    let op = match mname {
                        "wrapping_add" => BinOp::Add,
                        "wrapping_sub" => BinOp::Sub,
                        "wrapping_mul" => BinOp::Mul,
                        "wrapping_shl" => BinOp::Shl,
                        "wrapping_shr" => BinOp::Shr,
                        _ => unreachable!(),
                    };
                    let rty = recv.ty;
                    return HirExpr {
                        kind: HirExprKind::WrappingBinary {
                            op,
                            lhs: Box::new(recv),
                            rhs: Box::new(rhs),
                        },
                        ty: rty,
                        span: sp,
                    };
                }
                if mname == "len" && args.is_empty() {
                    if let TypeKind::Array { len, .. } = self.types.kind(recv.ty).clone() {
                        let ret_ty = expected.filter(|t| self.types.is_int(*t)).unwrap_or(TypeInterner::I32);
                        return HirExpr { kind: HirExprKind::IntLit(len as u128), ty: ret_ty, span: sp };
                    }
                    if let TypeKind::Slice { .. } = self.types.kind(recv.ty).clone() {
                        return HirExpr {
                            kind: HirExprKind::SliceLen { slice: Box::new(recv) },
                            ty: TypeInterner::USIZE,
                            span: sp,
                        };
                    }
                    if Some(recv.ty) == self.types.string {
                        if let TypeKind::Struct(sid) = self.types.kind(recv.ty).clone() {
                            let st = self.types.intern(TypeKind::Slice { elem: TypeInterner::U8, mutable: false });
                            let sl = HirExpr {
                                kind: HirExprKind::SliceFromStr { str_expr: Box::new(recv), struct_id: sid },
                                ty: st,
                                span: sp,
                            };
                            return HirExpr {
                                kind: HirExprKind::SliceLen { slice: Box::new(sl) },
                                ty: TypeInterner::USIZE,
                                span: sp,
                            };
                        }
                    }
                }
                if mname == "as_slice" && args.is_empty() && Some(recv.ty) == self.types.string {
                    if let TypeKind::Struct(sid) = self.types.kind(recv.ty).clone() {
                        let st = self.types.intern(TypeKind::Slice { elem: TypeInterner::U8, mutable: false });
                        return HirExpr {
                            kind: HirExprKind::SliceFromStr {
                                str_expr: Box::new(recv),
                                struct_id: sid,
                            },
                            ty: st,
                            span: sp,
                        };
                    }
                }
                if (mname == "as_ptr" || mname == "as_mut_ptr") && args.is_empty() {
                    let want_mut = mname == "as_mut_ptr";
                    if !self.in_unsafe {
                        self.diags.error(
                            "E0133",
                            format!("raw pointer `{mname}` requires `unsafe` block"),
                            sp,
                        );
                    }
                    if let TypeKind::Slice { elem, mutable } = self.types.kind(recv.ty).clone() {
                        if want_mut && !mutable {
                            self.diags.error("E0384", "cannot take `*mut` pointer from immutable `Slice[T]`", sp);
                        }
                        let pty = self.types.intern(TypeKind::RawPtr { mutable: want_mut, inner: elem });
                        return HirExpr {
                            kind: HirExprKind::SlicePtr { slice: Box::new(recv) },
                            ty: pty,
                            span: sp,
                        };
                    }
                    if let (HirExprKind::Local(lid), TypeKind::Array { elem, .. }) =
                        (&recv.kind, self.types.kind(recv.ty).clone())
                    {
                        if want_mut && !self.locals[lid.0 as usize].mutable {
                            self.diags.error("E0384", "cannot take `*mut` pointer from immutable `const` array", sp);
                        }
                        let pty = self.types.intern(TypeKind::RawPtr { mutable: want_mut, inner: elem });
                        return HirExpr {
                            kind: HirExprKind::AddrOf { local: *lid, mutable: want_mut },
                            ty: pty,
                            span: sp,
                        };
                    }
                }
                if (mname == "as_slice" || mname == "as_mut_slice") && args.is_empty() {
                    let want_mut = mname == "as_mut_slice";
                    if let (HirExprKind::Local(lid), TypeKind::Array { elem, len }) =
                        (&recv.kind, self.types.kind(recv.ty).clone())
                    {
                        if want_mut && !self.locals[lid.0 as usize].mutable {
                            self.diags.error("E0384", "cannot take `MutSlice` of immutable `const` array", sp);
                        }
                        let st = self.types.intern(TypeKind::Slice { elem, mutable: want_mut });
                        return HirExpr {
                            kind: HirExprKind::SliceFromArray {
                                local: *lid,
                                elem,
                                len,
                                mutable: want_mut,
                            },
                            ty: st,
                            span: sp,
                        };
                    }
                    if let (HirExprKind::Local(lid), TypeKind::Struct(sid), Some(elem)) =
                        (&recv.kind, self.types.kind(recv.ty).clone(), self.types.grow_elem(recv.ty))
                    {
                        if want_mut && !self.locals[lid.0 as usize].mutable {
                            self.diags.error("E0384", "cannot take `MutSlice` of immutable `const` array", sp);
                        }
                        let st = self.types.intern(TypeKind::Slice { elem, mutable: want_mut });
                        return HirExpr {
                            kind: HirExprKind::SliceFromGrow {
                                local: *lid,
                                struct_id: sid,
                                elem,
                                mutable: want_mut,
                            },
                            ty: st,
                            span: sp,
                        };
                    }
                }
                if mname == "contains" && args.len() == 1 {
                    if let Some((elem_ty, suf)) = self.types.grow_info(recv.ty).map(|(e, s)| (e, s.to_owned())) {
                        return self.grow_contains(recv, elem_ty, &suf, args[0].expr, sp);
                    }
                }
                if matches!(self.types.kind(recv.ty), TypeKind::RawPtr { .. }) {
                    if mname == "is_null" && args.is_empty() {
                        return HirExpr {
                            kind: HirExprKind::PtrIsNull { ptr: Box::new(recv) },
                            ty: TypeInterner::BOOL,
                            span: sp,
                        };
                    }
                    if (mname == "add" || mname == "offset") && args.len() == 1 {
                        if !self.in_unsafe {
                            self.diags.error(
                                "E0133",
                                format!("raw pointer `{mname}` requires `unsafe` block"),
                                sp,
                            );
                        }
                        let off = self.check_expr(args[0].expr, Some(TypeInterner::ISIZE));
                        if !self.types.is_int(off.ty) && off.ty != TypeInterner::ERROR {
                            self.diags.error(
                                "E0308",
                                format!("pointer offset must be integer, found {}", self.types.display(off.ty)),
                                off.span,
                            );
                        }
                        let elem = match self.types.kind(recv.ty) {
                            TypeKind::RawPtr { inner, .. } => *inner,
                            _ => TypeInterner::ERROR,
                        };
                        let rty = recv.ty;
                        return HirExpr {
                            kind: HirExprKind::PtrAdd {
                                ptr: Box::new(recv),
                                elem,
                                offset: Box::new(off),
                            },
                            ty: rty,
                            span: sp,
                        };
                    }
                }
                self.diags.error(
                    "E0599",
                    format!("no method '{mname}' found for type {}", self.types.display(recv.ty)),
                    sp,
                );
                HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp }
            }
            ExprKind::Call { callee, type_args, args } => {
                let cname = self.interner.get(*callee);
                let has_local_or_imported_fn = self.mod_env.has_fn(self.file, *callee);
                if cname == "fn_addr" && !has_local_or_imported_fn {
                    if !self.in_unsafe {
                        self.diags.error("E0133", "call to `fn_addr` requires `unsafe` block", sp);
                    }
                    if !type_args.is_empty() || args.len() != 1 {
                        self.diags.error("E0061", "`fn_addr` expects 1 function name argument", sp);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    let ExprKind::Ident(fsym) = self.ast.exprs[args[0].expr.0 as usize].kind else {
                        self.diags.error("E0308", "`fn_addr` expects a function name", args[0].span);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    };
                    let ptr_ty = self.types.intern(TypeKind::RawPtr { mutable: false, inner: TypeInterner::U8 });
                    match self.mod_env.lookup_fn(self.file, fsym) {
                        modules::Lookup::Found(sig) => {
                            return HirExpr {
                                kind: HirExprKind::FnAddr { callee: sig.id },
                                ty: ptr_ty,
                                span: sp,
                            };
                        }
                        _ => {
                            self.diags.error("E0425", format!("cannot find function '{}' for `fn_addr`", self.interner.get(fsym)), args[0].span);
                            return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                        }
                    }
                }
                if (cname == "needs_drop" || cname == "is_copy" || cname == "is_send") && !has_local_or_imported_fn {
                    if type_args.len() != 1 || !args.is_empty() {
                        self.diags.error(
                            "E0107",
                            format!("`{cname}` expects 1 type arg (`{cname}::[T]()`) and 0 value args"),
                            sp,
                        );
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    let q_ty = resolve_type_ast(self.ast, type_args[0], self.interner, self.types, self.mod_env, self.diags);
                    let flag = match cname {
                        "needs_drop" => TypeFlags::NEEDS_DROP,
                        "is_copy" => TypeFlags::IS_COPY,
                        _ => TypeFlags::IS_SEND,
                    };
                    return HirExpr {
                        kind: HirExprKind::BoolLit(self.types.flags(q_ty).has(flag)),
                        ty: TypeInterner::BOOL,
                        span: sp,
                    };
                }
                if (cname == "slice_from_raw_parts" || cname == "mut_slice_from_raw_parts") && !has_local_or_imported_fn {
                    let want_mut = cname == "mut_slice_from_raw_parts";
                    if !self.in_unsafe {
                        self.diags.error("E0133", format!("call to `{cname}` requires `unsafe` block"), sp);
                    }
                    if type_args.len() != 1 || args.len() != 2 {
                        self.diags.error(
                            "E0107",
                            format!("`{cname}` expects 1 type arg and 2 arguments (ptr, len)"),
                            sp,
                        );
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    let elem_ty = resolve_type_ast(self.ast, type_args[0], self.interner, self.types, self.mod_env, self.diags);
                    let ptr_e = self.check_expr(args[0].expr, None);
                    let len_e = self.check_expr(args[1].expr, Some(TypeInterner::USIZE));
                    match self.types.kind(ptr_e.ty).clone() {
                        TypeKind::RawPtr { mutable, inner } if inner == elem_ty => {
                            if want_mut && !mutable {
                                self.diags.error("E0384", "`mut_slice_from_raw_parts` requires a `*mut T` pointer", sp);
                            }
                        }
                        _ if ptr_e.ty != TypeInterner::ERROR => {
                            self.diags.error(
                                "E0308",
                                format!("`{cname}` expects pointer to {}, found {}", self.types.display(elem_ty), self.types.display(ptr_e.ty)),
                                ptr_e.span,
                            );
                        }
                        _ => {}
                    }
                    self.expect_ty(TypeInterner::USIZE, len_e.ty, len_e.span);
                    let slice_ty = self.types.intern(TypeKind::Slice { elem: elem_ty, mutable: want_mut });
                    return HirExpr {
                        kind: HirExprKind::SliceFromRawParts {
                            ptr: Box::new(ptr_e),
                            len: Box::new(len_e),
                        },
                        ty: slice_ty,
                        span: sp,
                    };
                }
                if cname == "str_from_raw_utf8" && !has_local_or_imported_fn {
                    if !self.in_unsafe {
                        self.diags.error("E0133", "call to `str_from_raw_utf8` requires `unsafe` block", sp);
                    }
                    if !type_args.is_empty() || args.len() != 2 {
                        self.diags.error("E0061", "`str_from_raw_utf8` expects (ptr: *const u8, len: usize)", sp);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    let ptr_ty = self.types.intern(TypeKind::RawPtr { mutable: false, inner: TypeInterner::U8 });
                    let ptr_e = self.check_expr(args[0].expr, Some(ptr_ty));
                    let len_e = self.check_expr(args[1].expr, Some(TypeInterner::USIZE));
                    self.expect_ty(ptr_ty, ptr_e.ty, ptr_e.span);
                    self.expect_ty(TypeInterner::USIZE, len_e.ty, len_e.span);
                    return self.builtin("$str_from_bytes", vec![ptr_e, len_e], sp);
                }
                if cname == "is_valid_utf8" && !has_local_or_imported_fn {
                    if !type_args.is_empty() || args.len() != 1 {
                        self.diags.error("E0061", "`is_valid_utf8` expects 1 argument (Slice[u8])", sp);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    let sl_ty = self.types.intern(TypeKind::Slice { elem: TypeInterner::U8, mutable: false });
                    let sl_e = self.check_expr(args[0].expr, Some(sl_ty));
                    self.expect_ty(sl_ty, sl_e.ty, sl_e.span);
                    let ptr_ty = self.types.intern(TypeKind::RawPtr { mutable: false, inner: TypeInterner::U8 });
                    let mut stmts = Vec::new();
                    let sl_tmp = self.temp(sl_e, &mut stmts);
                    let ptr_e = HirExpr { kind: HirExprKind::SlicePtr { slice: Box::new(sl_tmp.clone()) }, ty: ptr_ty, span: sp };
                    let len_e = HirExpr { kind: HirExprKind::SliceLen { slice: Box::new(sl_tmp) }, ty: TypeInterner::USIZE, span: sp };
                    let call = self.builtin("$str_is_utf8", vec![ptr_e, len_e], sp);
                    return prelude::block(stmts, Some(call), sp);
                }
                if (cname == "drop_in_place" || cname == "ptr_read") && !has_local_or_imported_fn {
                    if !self.in_unsafe {
                        self.diags.error("E0133", format!("call to `{cname}` requires `unsafe` block"), sp);
                    }
                    if type_args.len() != 1 || args.len() != 1 {
                        self.diags.error(
                            "E0107",
                            format!("`{cname}` expects 1 type arg (`{cname}::[T](ptr)`) and 1 pointer argument"),
                            sp,
                        );
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    let q_ty = resolve_type_ast(self.ast, type_args[0], self.interner, self.types, self.mod_env, self.diags);
                    let ptr_e = self.check_expr(args[0].expr, None);
                    match self.types.kind(ptr_e.ty).clone() {
                        TypeKind::RawPtr { mutable, inner } if inner == q_ty => {
                            if cname == "drop_in_place" && !mutable {
                                self.diags.error("E0384", "`drop_in_place` requires a mutable `*mut T` pointer", sp);
                            }
                        }
                        _ if ptr_e.ty != TypeInterner::ERROR => {
                            self.diags.error(
                                "E0308",
                                format!("`{cname}` expects pointer to {}, found {}", self.types.display(q_ty), self.types.display(ptr_e.ty)),
                                ptr_e.span,
                            );
                        }
                        _ => {}
                    }
                    if cname == "drop_in_place" {
                        return HirExpr {
                            kind: HirExprKind::DropInPlace { ptr: Box::new(ptr_e), elem: q_ty },
                            ty: TypeInterner::UNIT,
                            span: sp,
                        };
                    }
                    return HirExpr {
                        kind: HirExprKind::PtrRead { ptr: Box::new(ptr_e), elem: q_ty },
                        ty: q_ty,
                        span: sp,
                    };
                }
                if (cname == "size_of" || cname == "align_of") && !has_local_or_imported_fn {
                    if type_args.len() != 1 || !args.is_empty() {
                        self.diags.error(
                            "E0107",
                            format!("`{cname}` expects 1 type arg (`{cname}::[T]()`) and 0 value args"),
                            sp,
                        );
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    let q_ty = resolve_type_ast(self.ast, type_args[0], self.interner, self.types, self.mod_env, self.diags);
                    let lay = self.layouts.layout_of_all(q_ty, self.types, self.structs, self.enums);
                    let val = if cname == "size_of" { lay.size } else { lay.align };
                    return HirExpr { kind: HirExprKind::IntLit(val as u128), ty: TypeInterner::USIZE, span: sp };
                }
                if matches!(cname, "input" | "output") && !has_local_or_imported_fn {
                    if !type_args.is_empty() {
                        self.diags.error("E0107", format!("{cname} does not take type arguments"), sp);
                    }
                    return if cname == "input" { self.input(args, sp) } else { self.output(args, sp) };
                }
                if !has_local_or_imported_fn && type_args.is_empty() {
                    if let Some(target_ty) = self.types.by_name(cname) {
                        if target_ty != TypeInterner::UNIT {
                            return self.checked_convert(target_ty, cname, args, sp);
                        }
                    }
                }
                if (cname == "addr_of" || cname == "addr_of_mut") && !has_local_or_imported_fn {
                    let want_mut = cname == "addr_of_mut";
                    if args.len() != 1 {
                        self.diags.error("E0061", format!("`{cname}` expects 1 argument, found {}", args.len()), sp);
                        return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                    }
                    let target = self.check_expr(args[0].expr, None);
                    if let HirExprKind::Local(lid) = target.kind {
                        if want_mut && !self.locals[lid.0 as usize].mutable {
                            self.diags.error("E0384", "cannot take `addr_of_mut` of immutable `const` variable", sp);
                        }
                        let pty = self.types.intern(TypeKind::RawPtr {
                            mutable: want_mut,
                            inner: target.ty,
                        });
                        return HirExpr {
                            kind: HirExprKind::AddrOf { local: lid, mutable: want_mut },
                            ty: pty,
                            span: sp,
                        };
                    }
                    self.diags.error("E0308", format!("`{cname}` requires a local variable"), sp);
                    return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
                }
                // `Name()` (no fields named) for a struct whose fields all have
                // defaults is sugar for `Name(...)` with every field defaulted.
                if args.is_empty() && !has_local_or_imported_fn {
                    if let modules::Lookup::Found(sid) = self.mod_env.lookup_struct(self.file, *callee) {
                        return self.check_expr_struct_lit_fields(sid, &[], sp);
                    }
                }
                let sig = match self.mod_env.lookup_fn(self.file, *callee) {
                    modules::Lookup::Found(sig) => sig,
                    res => {
                        let label = self.interner.get(*callee).to_owned();
                        modules::report_lookup_err(self.diags, "function", &label, sp, &res);
                        return HirExpr {
                            kind: HirExprKind::Error,
                            ty: TypeInterner::ERROR,
                            span: sp,
                        };
                    }
                };
                if sig.is_extern_c && !self.in_unsafe {
                    self.diags.error(
                        "E0133",
                        format!(
                            "call to extern \"C\" function '{}' requires an `unsafe` block",
                            self.interner.get(*callee)
                        ),
                        sp,
                    );
                }
                let label = self.interner.get(*callee).to_owned();
                self.check_call_with_sig(&sig, args, None, sp, &label)
            }
            ExprKind::Match { scrutinee, arms } => {
                let scrut = self.check_expr(*scrutinee, None);
                let sty = scrut.ty;
                let before_init = self.initialized.clone();
                let before_moved = self.moved.clone();
                let mut h_arms = Vec::with_capacity(arms.len());
                let mut arm_states: Vec<(HashSet<LocalId>, HashSet<LocalId>, bool)> = Vec::with_capacity(arms.len());
                let mut has_wildcard = false;
                let mut covered_variants: HashSet<usize> = HashSet::new();
                let mut covered_true = false;
                let mut covered_false = false;

                for arm in arms {
                    self.initialized = before_init.clone();
                    self.moved = before_moved.clone();
                    self.scopes.push(HashMap::new());
                    let pat = match &arm.pat {
                        PatternAst::Wildcard => {
                            has_wildcard = true;
                            HirPattern::Wildcard
                        }
                        PatternAst::Bool(b) => {
                            self.expect_ty(TypeInterner::BOOL, sty, arm.span);
                            if *b { covered_true = true; } else { covered_false = true; }
                            HirPattern::Bool(*b)
                        }
                        PatternAst::Int(v) => {
                            if !self.types.is_int(sty) && sty != TypeInterner::ERROR {
                                self.diags.error("E0308", format!("integer pattern against {}", self.types.display(sty)), arm.span);
                            }
                            HirPattern::Int(*v)
                        }
                        PatternAst::Variant { enum_name, variant, bindings, .. } => {
                            if let TypeKind::Enum(eid) = self.types.kind(sty).clone() {
                                let edef = &self.enums[eid.0 as usize];
                                let base_ok = self.enum_base_names.get(&edef.name) == Some(enum_name);
                                if edef.name != *enum_name && !base_ok {
                                    self.diags.error("E0308", format!("expected pattern for enum '{}'", edef.name_str), arm.span);
                                }
                                if let Some((vidx, vd)) = edef.variants.iter().enumerate().find(|(_, v)| v.name == *variant) {
                                    covered_variants.insert(vidx);
                                    if bindings.len() != vd.fields.len() {
                                        self.diags.error(
                                            "E0023",
                                            format!("variant '{}' has {} field(s), pattern binds {}", vd.name_str, vd.fields.len(), bindings.len()),
                                            arm.span,
                                        );
                                    }
                                    let mut hbinds = Vec::with_capacity(bindings.len());
                                    for (i, &bsym) in bindings.iter().enumerate() {
                                        if self.interner.get(bsym) == "_" {
                                            hbinds.push(None);
                                        } else {
                                            let fty = vd.fields.get(i).copied().unwrap_or(TypeInterner::ERROR);
                                            let lid = self.add_local(bsym, fty, false, false, arm.span);
                                            self.initialized.insert(lid);
                                            hbinds.push(Some(lid));
                                        }
                                    }
                                    HirPattern::Variant { enum_id: eid, variant_idx: vidx as u32, bindings: hbinds }
                                } else {
                                    self.diags.error("E0599", format!("no variant '{}' in '{}'", self.interner.get(*variant), edef.name_str), arm.span);
                                    HirPattern::Wildcard
                                }
                            } else {
                                self.diags.error("E0308", format!("variant pattern on non-enum {}", self.types.display(sty)), arm.span);
                                HirPattern::Wildcard
                            }
                        }
                    };
                    let body = self.check_block(arm.body, None);
                    self.scopes.pop();
                    let arm_div = body.ty == TypeInterner::NEVER;
                    arm_states.push((self.initialized.clone(), self.moved.clone(), arm_div));
                    h_arms.push(HirMatchArm { pat, body });
                }

                // Exhaustiveness check (E0510)!
                let mut all_covered = has_wildcard;
                if !has_wildcard && sty != TypeInterner::ERROR {
                    match self.types.kind(sty).clone() {
                        TypeKind::Enum(eid) => {
                            let edef = &self.enums[eid.0 as usize];
                            all_covered = true;
                            for (i, vd) in edef.variants.iter().enumerate() {
                                if !covered_variants.contains(&i) {
                                    all_covered = false;
                                    self.diags.error(
                                        "E0510",
                                        format!("non-exhaustive match on '{}': missing variant '{}'", edef.name_str, vd.name_str),
                                        sp,
                                    );
                                }
                            }
                        }
                        TypeKind::Bool => {
                            all_covered = covered_true && covered_false;
                            if !covered_true || !covered_false {
                                self.diags.error("E0510", "non-exhaustive match on bool", sp);
                            }
                        }
                        _ if self.types.is_int(sty) => {
                            self.diags.error("E0510", "non-exhaustive match on integer (add `_:` arm)", sp);
                        }
                        _ => {}
                    }
                }

                let mut joined_moved = before_moved.clone();
                let mut non_div_inits: Vec<&HashSet<LocalId>> = Vec::new();
                for (a_init, a_moved, a_div) in &arm_states {
                    if !*a_div {
                        non_div_inits.push(a_init);
                        for &m in a_moved {
                            joined_moved.insert(m);
                        }
                    }
                }
                if all_covered && !non_div_inits.is_empty() {
                    let mut init_inter = non_div_inits[0].clone();
                    for s in &non_div_inits[1..] {
                        init_inter.retain(|id| s.contains(id));
                    }
                    self.initialized = init_inter;
                } else {
                    self.initialized = before_init;
                }
                self.moved = joined_moved;

                let match_ty = if has_wildcard
                    || matches!(self.types.kind(sty), TypeKind::Enum(_) | TypeKind::Bool)
                {
                    if !arms.is_empty() && h_arms.iter().all(|a| a.body.ty == TypeInterner::NEVER) {
                        TypeInterner::NEVER
                    } else {
                        TypeInterner::UNIT
                    }
                } else {
                    TypeInterner::UNIT
                };

                HirExpr {
                    kind: HirExprKind::Match { scrutinee: Box::new(scrut), arms: h_arms },
                    ty: match_ty,
                    span: sp,
                }
            }
            ExprKind::If {
                cond,
                then_block,
                else_block,
            } => {
                let c = self.check_expr(*cond, Some(TypeInterner::BOOL));
                self.expect_ty(TypeInterner::BOOL, c.ty, c.span);
                let before_init = self.initialized.clone();
                let before_moved = self.moved.clone();

                let tb = self.check_block(*then_block, expected);
                let then_init = self.initialized.clone();
                let then_moved = self.moved.clone();
                let then_div = tb.ty == TypeInterner::NEVER;

                self.initialized = before_init.clone();
                self.moved = before_moved.clone();
                let eb = else_block.map(|b| self.check_block(b, expected.or(Some(tb.ty))));
                let else_init = if eb.is_some() { self.initialized.clone() } else { before_init.clone() };
                let else_moved = if eb.is_some() { self.moved.clone() } else { before_moved.clone() };
                let else_div = eb.as_ref().is_some_and(|b| b.ty == TypeInterner::NEVER);

                match (then_div, else_div, eb.is_some()) {
                    (true, true, _) => {
                        self.initialized = before_init;
                        self.moved = before_moved;
                    }
                    (true, false, _) => {
                        self.initialized = else_init;
                        self.moved = else_moved;
                    }
                    (false, true, true) => {
                        self.initialized = then_init;
                        self.moved = then_moved;
                    }
                    _ => {
                        self.initialized = then_init.intersection(&else_init).copied().collect();
                        self.moved = then_moved.union(&else_moved).copied().collect();
                    }
                }

                let ty = match &eb {
                    Some(else_b) => {
                        if tb.ty == TypeInterner::NEVER {
                            else_b.ty
                        } else if else_b.ty == TypeInterner::NEVER {
                            tb.ty
                        } else {
                            self.expect_ty(tb.ty, else_b.ty, sp);
                            tb.ty
                        }
                    }
                    None => TypeInterner::UNIT,
                };
                HirExpr {
                    kind: HirExprKind::If {
                        cond: Box::new(c),
                        then_block: tb,
                        else_block: eb,
                    },
                    ty,
                    span: sp,
                }
            }
            ExprKind::While { cond, body } => {
                let c = self.check_expr(*cond, Some(TypeInterner::BOOL));
                self.expect_ty(TypeInterner::BOOL, c.ty, c.span);
                let before_init = self.initialized.clone();
                let before_moved = self.moved.clone();
                self.loop_depth += 1;
                self.loop_breaks.push(Vec::new());
                let b = self.check_block(*body, Some(TypeInterner::UNIT));
                let _ = self.loop_breaks.pop();
                self.loop_depth -= 1;
                if b.ty != TypeInterner::NEVER {
                    self.check_loop_carried_moves(&before_init, &before_moved, sp);
                }
                let body_moved = self.moved.clone();
                self.initialized = before_init;
                self.moved = before_moved.union(&body_moved).copied().collect();
                HirExpr {
                    kind: HirExprKind::While { cond: Box::new(c), body: b },
                    ty: TypeInterner::UNIT,
                    span: sp,
                }
            }
            ExprKind::Loop { body } => {
                let before_init = self.initialized.clone();
                let before_moved = self.moved.clone();
                self.loop_depth += 1;
                self.loop_breaks.push(Vec::new());
                let b = self.check_block(*body, Some(TypeInterner::UNIT));
                let breaks = self.loop_breaks.pop().unwrap_or_default();
                self.loop_depth -= 1;
                if b.ty != TypeInterner::NEVER {
                    self.check_loop_carried_moves(&before_init, &before_moved, sp);
                }
                let body_moved = self.moved.clone();
                self.moved = before_moved.union(&body_moved).copied().collect();
                let ty = if breaks.is_empty() {
                    self.initialized = before_init;
                    TypeInterner::NEVER
                } else {
                    let mut inter = breaks[0].clone();
                    for br in &breaks[1..] {
                        inter.retain(|id| br.contains(id));
                    }
                    self.initialized = inter;
                    TypeInterner::UNIT
                };
                HirExpr {
                    kind: HirExprKind::Loop { body: b },
                    ty,
                    span: sp,
                }
            }
            ExprKind::ForRange {
                var,
                start,
                end,
                inclusive,
                body,
            } => {
                let s_expr = self.check_expr(*start, None);
                let idx_ty = s_expr.ty;
                let e_expr = self.check_expr(*end, Some(idx_ty));
                self.expect_ty(idx_ty, e_expr.ty, e_expr.span);
                if !self.types.is_int(idx_ty) && idx_ty != TypeInterner::ERROR {
                    self.diags.error(
                        "E0308",
                        format!("for-range bounds must be integers, found {}", self.types.display(idx_ty)),
                        sp,
                    );
                }

                self.scopes.push(HashMap::new());
                let v_lid = self.add_local(*var, idx_ty, true, false, sp);
                self.initialized.insert(v_lid);
                let end_lid = self.add_local(*var, idx_ty, false, false, sp);
                if let Some(sc) = self.scopes.last_mut() {
                    sc.insert(*var, v_lid);
                }
                self.initialized.insert(end_lid);

                let before_init = self.initialized.clone();
                let before_moved = self.moved.clone();
                self.loop_depth += 1;
                self.loop_breaks.push(Vec::new());
                let loop_body = self.check_block(*body, Some(TypeInterner::UNIT));
                let _ = self.loop_breaks.pop();
                self.loop_depth -= 1;
                if loop_body.ty != TypeInterner::NEVER {
                    self.check_loop_carried_moves(&before_init, &before_moved, sp);
                }
                let body_moved = self.moved.clone();
                self.initialized = before_init;
                self.moved = before_moved.union(&body_moved).copied().collect();
                let step_stmt = HirStmt::Assign {
                    local: v_lid,
                    field_path: Vec::new(),
                    index: None,
                    value: HirExpr {
                        kind: HirExprKind::Binary {
                            op: BinOp::Add,
                            lhs: Box::new(HirExpr {
                                kind: HirExprKind::Local(v_lid),
                                ty: idx_ty,
                                span: sp,
                            }),
                            rhs: Box::new(HirExpr {
                                kind: HirExprKind::IntLit(1),
                                ty: idx_ty,
                                span: sp,
                            }),
                        },
                        ty: idx_ty,
                        span: sp,
                    },
                    span: sp,
                };
                let cmp_op = if *inclusive { BinOp::Le } else { BinOp::Lt };
                let cond = HirExpr {
                    kind: HirExprKind::Binary {
                        op: cmp_op,
                        lhs: Box::new(HirExpr {
                            kind: HirExprKind::Local(v_lid),
                            ty: idx_ty,
                            span: sp,
                        }),
                        rhs: Box::new(HirExpr {
                            kind: HirExprKind::Local(end_lid),
                            ty: idx_ty,
                            span: sp,
                        }),
                    },
                    ty: TypeInterner::BOOL,
                    span: sp,
                };
                self.scopes.pop();
                HirExpr {
                    kind: HirExprKind::Block(HirBlock {
                        stmts: vec![
                            HirStmt::Let {
                                local: v_lid,
                                init: s_expr,
                                span: sp,
                            },
                            HirStmt::Let {
                                local: end_lid,
                                init: e_expr,
                                span: sp,
                            },
                            HirStmt::Expr(HirExpr {
                                kind: HirExprKind::ForLoop {
                                    cond: Box::new(cond),
                                    step: Box::new(step_stmt),
                                    body: loop_body,
                                },
                                ty: TypeInterner::UNIT,
                                span: sp,
                            }),
                        ],
                        tail: None,
                        ty: TypeInterner::UNIT,
                    }),
                    ty: TypeInterner::UNIT,
                    span: sp,
                }
            }
            ExprKind::For { var, spec, body } => match spec {
                ForSpecAst::Single(e) => {
                    let subject = self.check_expr(*e, None);
                    if self.types.is_int(subject.ty) {
                        let idx_ty = subject.ty;
                        let start_hir = HirExpr { kind: HirExprKind::IntLit(0), ty: idx_ty, span: sp };
                        self.build_ranged_for(*var, start_hir, subject, None, true, *body, sp)
                    } else if self.types.is_grow(subject.ty)
                        || matches!(self.types.kind(subject.ty), TypeKind::Array { .. } | TypeKind::Slice { .. }) {
                        self.build_collection_for(*var, subject, *body, sp)
                    } else if subject.ty != TypeInterner::ERROR {
                        self.diags.error(
                            "E0308",
                            format!(
                                "`for ... in (...)` expects an integer count or a collection, found {}",
                                self.types.display(subject.ty)
                            ),
                            sp,
                        );
                        HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp }
                    } else {
                        HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp }
                    }
                }
                ForSpecAst::CountStep { end, step } => {
                    if step.var != *var {
                        self.diags.error(
                            "E0308",
                            format!(
                                "`for` step variable '{}' does not match loop variable '{}'",
                                self.interner.get(step.var),
                                self.interner.get(*var)
                            ),
                            step.span,
                        );
                    }
                    let (ascending, step_expr) = for_step_info(&step.kind);
                    if !ascending {
                        self.diags.rich(
                            "E0308",
                            "Ambiguous `for` direction",
                            "A `for` loop with only an end count and a decrementing step (`i--`) has no explicit starting point, so the direction is ambiguous.",
                            Some("for i in (N, 0, i--):".to_owned()),
                            step.span,
                        );
                    }
                    let end_hir = self.check_expr(*end, None);
                    let idx_ty = end_hir.ty;
                    let start_hir = HirExpr { kind: HirExprKind::IntLit(0), ty: idx_ty, span: sp };
                    self.build_ranged_for(*var, start_hir, end_hir, step_expr, ascending, *body, sp)
                }
                ForSpecAst::RangeStep { start, end, step } => {
                    if step.var != *var {
                        self.diags.error(
                            "E0308",
                            format!(
                                "`for` step variable '{}' does not match loop variable '{}'",
                                self.interner.get(step.var),
                                self.interner.get(*var)
                            ),
                            step.span,
                        );
                    }
                    let (ascending, step_expr) = for_step_info(&step.kind);
                    let start_hir = self.check_expr(*start, None);
                    let idx_ty = start_hir.ty;
                    let end_hir = self.check_expr(*end, Some(idx_ty));
                    self.build_ranged_for(*var, start_hir, end_hir, step_expr, ascending, *body, sp)
                }
            },
            ExprKind::Unsafe { body } => {
                let prev = self.in_unsafe;
                self.in_unsafe = true;
                let b = self.check_block(*body, expected);
                self.in_unsafe = prev;
                let ty = b.ty;
                HirExpr {
                    kind: HirExprKind::Unsafe { body: b },
                    ty,
                    span: sp,
                }
            }
            ExprKind::Block(bid) => {
                let b = self.check_block(*bid, expected);
                let ty = b.ty;
                HirExpr {
                    kind: HirExprKind::Block(b),
                    ty,
                    span: sp,
                }
            }
            ExprKind::Error => HirExpr {
                kind: HirExprKind::Error,
                ty: TypeInterner::ERROR,
                span: sp,
            },
        }
    }

    /// Desugars a bounded `for i in (start, end, step):` loop (ADR-017 §8) into
    /// `{ v = start; end_ = end; while (v < end_) { body; v += step } }` (ascending)
    /// or the `>`/`-=` form (descending), mirroring the existing `ForRange` lowering.
    fn build_ranged_for(
        &mut self,
        var: Symbol,
        start_hir: HirExpr,
        end_hir: HirExpr,
        step_expr: Option<ExprId>,
        ascending: bool,
        body: BlockId,
        sp: Span,
    ) -> HirExpr {
        let idx_ty = start_hir.ty;
        self.expect_ty(idx_ty, end_hir.ty, end_hir.span);
        if !self.types.is_int(idx_ty) && idx_ty != TypeInterner::ERROR {
            self.diags.error(
                "E0308",
                format!("`for` bounds must be integers, found {}", self.types.display(idx_ty)),
                sp,
            );
        }
        let step_hir = match step_expr {
            Some(eid) => {
                let s = self.check_expr(eid, Some(idx_ty));
                self.expect_ty(idx_ty, s.ty, s.span);
                if let HirExprKind::IntLit(v) = s.kind {
                    if v == 0 {
                        self.diags.error("E0308", "`for` step must not be zero", s.span);
                    } else if self.types.is_signed_int(idx_ty) && (v as i128) < 0 {
                        self.diags.error(
                            "E0308",
                            "`for` step amount must be positive; use `i -= N` to count down",
                            s.span,
                        );
                    }
                }
                s
            }
            None => HirExpr { kind: HirExprKind::IntLit(1), ty: idx_ty, span: sp },
        };

        self.scopes.push(HashMap::new());
        let v_lid = self.add_local(var, idx_ty, true, false, sp);
        self.initialized.insert(v_lid);
        let end_lid = self.add_local(var, idx_ty, false, false, sp);
        if let Some(sc) = self.scopes.last_mut() {
            sc.insert(var, v_lid);
        }
        self.initialized.insert(end_lid);

        let before_init = self.initialized.clone();
        let before_moved = self.moved.clone();
        self.loop_depth += 1;
        self.loop_breaks.push(Vec::new());
        let loop_body = self.check_block(body, Some(TypeInterner::UNIT));
        let _ = self.loop_breaks.pop();
        self.loop_depth -= 1;
        if loop_body.ty != TypeInterner::NEVER {
            self.check_loop_carried_moves(&before_init, &before_moved, sp);
        }
        let body_moved = self.moved.clone();
        self.initialized = before_init;
        self.moved = before_moved.union(&body_moved).copied().collect();
        let update_op = if ascending { BinOp::Add } else { BinOp::Sub };
        let step_stmt = HirStmt::Assign {
            local: v_lid,
            field_path: Vec::new(),
            index: None,
            value: HirExpr {
                kind: HirExprKind::Binary {
                    op: update_op,
                    lhs: Box::new(HirExpr { kind: HirExprKind::Local(v_lid), ty: idx_ty, span: sp }),
                    rhs: Box::new(step_hir),
                },
                ty: idx_ty,
                span: sp,
            },
            span: sp,
        };
        let cmp_op = if ascending { BinOp::Lt } else { BinOp::Gt };
        let cond = HirExpr {
            kind: HirExprKind::Binary {
                op: cmp_op,
                lhs: Box::new(HirExpr { kind: HirExprKind::Local(v_lid), ty: idx_ty, span: sp }),
                rhs: Box::new(HirExpr { kind: HirExprKind::Local(end_lid), ty: idx_ty, span: sp }),
            },
            ty: TypeInterner::BOOL,
            span: sp,
        };
        self.scopes.pop();
        HirExpr {
            kind: HirExprKind::Block(HirBlock {
                stmts: vec![
                    HirStmt::Let { local: v_lid, init: start_hir, span: sp },
                    HirStmt::Let { local: end_lid, init: end_hir, span: sp },
                    HirStmt::Expr(HirExpr {
                        kind: HirExprKind::ForLoop {
                            cond: Box::new(cond),
                            step: Box::new(step_stmt),
                            body: loop_body,
                        },
                        ty: TypeInterner::UNIT,
                        span: sp,
                    }),
                ],
                tail: None,
                ty: TypeInterner::UNIT,
            }),
            ty: TypeInterner::UNIT,
            span: sp,
        }
    }

    /// Iterate fixed arrays and slices by value. A growable array stays
    /// borrowed for the loop so there is only one owner of its allocation.
    fn build_collection_for(&mut self, var: Symbol, subject: HirExpr, body: BlockId, sp: Span) -> HirExpr {
        let subj_ty = subject.ty;
        let grow_info = self.types.grow_info(subj_ty).map(|(e, s)| (e, s.to_owned()));
        let growable = grow_info.is_some();
        let elem_ty = match (grow_info.as_ref(), self.types.kind(subj_ty).clone()) {
            (Some((e, _)), _) => *e,
            (None, TypeKind::Array { elem, .. }) => elem,
            (None, TypeKind::Slice { elem, .. }) => elem,
            _ => unreachable!("caller only invokes build_collection_for for Array/Slice"),
        };

        self.scopes.push(HashMap::new());
        let borrowed = match subject.kind {
            HirExprKind::Local(id) if growable => Some(id),
            HirExprKind::Field { .. } if growable => {
                self.diags.error("E0412", "growable array iteration requires a local array", sp);
                self.scopes.pop();
                return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span: sp };
            }
            _ => None,
        };
        let subj_lid = borrowed.unwrap_or_else(|| self.add_local(var, subj_ty, false, false, sp));
        self.initialized.insert(subj_lid);
        let is_slice_loop = matches!(self.types.kind(subj_ty), TypeKind::Slice { .. });
        let idx_ty = if is_slice_loop { TypeInterner::USIZE } else { TypeInterner::I32 };
        let idx_lid = self.add_local(var, idx_ty, true, false, sp);
        self.initialized.insert(idx_lid);
        let item_lid = self.add_local(var, elem_ty, true, false, sp);
        if let Some(sc) = self.scopes.last_mut() {
            sc.insert(var, item_lid);
        }
        self.initialized.insert(item_lid);

        let subj_local_ref = HirExpr { kind: HirExprKind::Local(subj_lid), ty: subj_ty, span: sp };
        let idx_local_ref = HirExpr { kind: HirExprKind::Local(idx_lid), ty: idx_ty, span: sp };
        let len_expr = match (grow_info.as_ref(), self.types.kind(subj_ty).clone()) {
            (Some((_, suf)), _) => self.builtin(&format!("$length__{suf}"), vec![subj_local_ref.clone()], sp),
            (None, TypeKind::Array { len, .. }) => HirExpr { kind: HirExprKind::IntLit(len as u128), ty: TypeInterner::I32, span: sp },
            (None, TypeKind::Slice { .. }) => HirExpr {
                kind: HirExprKind::SliceLen { slice: Box::new(subj_local_ref.clone()) },
                ty: TypeInterner::USIZE,
                span: sp,
            },
            _ => unreachable!(),
        };
        let elem_read = match (grow_info.as_ref(), self.types.kind(subj_ty).clone()) {
            (Some((_, suf)), _) => {
                let idx_i64 = HirExpr { kind: HirExprKind::Cast { expr: Box::new(idx_local_ref.clone()), to: TypeInterner::I64 }, ty: TypeInterner::I64, span: sp };
                self.builtin(&format!("$get__{suf}"), vec![subj_local_ref, idx_i64], sp)
            }
            (None, TypeKind::Array { elem, len }) => HirExpr {
                kind: HirExprKind::Index {
                    base: Box::new(subj_local_ref.clone()),
                    elem,
                    len,
                    index: Box::new(idx_local_ref.clone()),
                },
                ty: elem,
                span: sp,
            },
            (None, TypeKind::Slice { elem, .. }) => HirExpr {
                kind: HirExprKind::SliceIndex {
                    slice: Box::new(subj_local_ref.clone()),
                    elem,
                    index: Box::new(idx_local_ref.clone()),
                },
                ty: elem,
                span: sp,
            },
            _ => unreachable!(),
        };

        let before_init = self.initialized.clone();
        let before_moved = self.moved.clone();
        let mutable = self.locals[subj_lid.0 as usize].mutable;
        self.locals[subj_lid.0 as usize].mutable = false;
        self.loop_depth += 1;
        self.loop_breaks.push(Vec::new());
        let mut loop_body = self.check_block(body, Some(TypeInterner::UNIT));
        let _ = self.loop_breaks.pop();
        self.loop_depth -= 1;
        self.locals[subj_lid.0 as usize].mutable = mutable;
        if growable && self.moved.contains(&subj_lid) {
            self.diags.error("E0412", "cannot move an array while iterating it", sp);
        }
        if loop_body.ty != TypeInterner::NEVER {
            self.check_loop_carried_moves(&before_init, &before_moved, sp);
        }
        let body_moved = self.moved.clone();
        self.initialized = before_init;
        self.moved = before_moved.union(&body_moved).copied().collect();
        loop_body.stmts.insert(
            0,
            HirStmt::Assign { local: item_lid, field_path: Vec::new(), index: None, value: elem_read, span: sp },
        );
        // Advance the hidden index before user code so continue makes progress.
        loop_body.stmts.insert(1, HirStmt::Assign {
            local: idx_lid,
            field_path: Vec::new(),
            index: None,
            value: HirExpr {
                kind: HirExprKind::Binary {
                    op: BinOp::Add,
                    lhs: Box::new(idx_local_ref.clone()),
                    rhs: Box::new(HirExpr { kind: HirExprKind::IntLit(1), ty: idx_ty, span: sp }),
                },
                ty: idx_ty,
                span: sp,
            },
            span: sp,
        });
        let cond = HirExpr {
            kind: HirExprKind::Binary { op: BinOp::Lt, lhs: Box::new(idx_local_ref), rhs: Box::new(len_expr) },
            ty: TypeInterner::BOOL,
            span: sp,
        };
        self.scopes.pop();
        let mut stmts = Vec::new();
        if borrowed.is_none() {
            stmts.push(HirStmt::Let { local: subj_lid, init: subject, span: sp });
        }
        stmts.push(HirStmt::Let {
            local: idx_lid,
            init: HirExpr { kind: HirExprKind::IntLit(0), ty: idx_ty, span: sp },
            span: sp,
        });
        stmts.push(HirStmt::Expr(HirExpr {
            kind: HirExprKind::While { cond: Box::new(cond), body: loop_body },
            ty: TypeInterner::UNIT,
            span: sp,
        }));
        HirExpr {
            kind: HirExprKind::Block(HirBlock {
                stmts,
                tail: None,
                ty: TypeInterner::UNIT,
            }),
            ty: TypeInterner::UNIT,
            span: sp,
        }
    }

    fn check_binary_types(&mut self, op: BinOp, lhs: HirExpr, rhs: HirExpr, sp: Span) -> HirExpr {
        self.expect_ty(lhs.ty, rhs.ty, rhs.span);
        if Some(lhs.ty) == self.types.string {
            match op {
                BinOp::Eq => return self.builtin("$str_eq", vec![lhs, rhs], sp),
                BinOp::Ne => {
                    let eq = self.builtin("$str_eq", vec![lhs, rhs], sp);
                    return HirExpr {
                        kind: HirExprKind::Unary { op: UnaryOp::Not, expr: Box::new(eq) },
                        ty: TypeInterner::BOOL,
                        span: sp,
                    };
                }
                BinOp::Add => return self.builtin("$str_concat", vec![lhs, rhs], sp),
                _ => {}
            }
        }
        let ty = match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                if !self.types.is_int(lhs.ty)
                    && !self.types.is_float(lhs.ty)
                    && lhs.ty != TypeInterner::ERROR
                {
                    self.diags.error(
                        "E0369",
                        format!("binary op {op:?} unsupported for {}", self.types.display(lhs.ty)),
                        sp,
                    );
                }
                lhs.ty
            }
            BinOp::Rem => {
                if !self.types.is_int(lhs.ty) && lhs.ty != TypeInterner::ERROR {
                    self.diags.error(
                        "E0369",
                        format!("remainder `%` requires integer operands, found {}", self.types.display(lhs.ty)),
                        sp,
                    );
                }
                lhs.ty
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                if !self.types.is_int(lhs.ty) && lhs.ty != TypeInterner::ERROR {
                    self.diags.error(
                        "E0369",
                        format!("bitwise op {op:?} requires integer, found {}", self.types.display(lhs.ty)),
                        sp,
                    );
                }
                lhs.ty
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                if lhs.ty != TypeInterner::ERROR {
                    let is_unit_enum = match self.types.kind(lhs.ty) {
                        TypeKind::Enum(eid) => self.enums[eid.0 as usize]
                            .variants
                            .iter()
                            .all(|v| v.fields.is_empty()),
                        _ => false,
                    };
                    let comparable = self.types.is_int(lhs.ty)
                        || self.types.is_float(lhs.ty)
                        || matches!(
                            self.types.kind(lhs.ty),
                            TypeKind::Bool | TypeKind::Char | TypeKind::RawPtr { .. }
                        )
                        || (matches!(op, BinOp::Eq | BinOp::Ne) && is_unit_enum);
                    if !comparable {
                        self.diags.error(
                            "E0369",
                            format!(
                                "comparison is not implemented for {}",
                                self.types.display(lhs.ty)
                            ),
                            sp,
                        );
                    }
                }
                TypeInterner::BOOL
            }
            BinOp::And | BinOp::Or => {
                self.expect_ty(TypeInterner::BOOL, lhs.ty, lhs.span);
                TypeInterner::BOOL
            }
        };
        HirExpr {
            kind: HirExprKind::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            ty,
            span: sp,
        }
    }

    fn record_move(&mut self, expr: &HirExpr) {
        if self.types.flags(expr.ty).has(TypeFlags::IS_COPY) {
            return;
        }
        match expr.kind {
            HirExprKind::Local(lid) => {
                if matches!(self.params.get(lid.0 as usize), Some((ParamMode::Let | ParamMode::Inout, _))) {
                    self.diags.error("E0401", "cannot move a borrowed parameter", expr.span);
                }
                self.moved.insert(lid);
            }
            HirExprKind::Field { .. } | HirExprKind::Index { .. } | HirExprKind::SliceIndex { .. } => {
                self.diags.error("E0401", "cannot move an owned value out of a field or index", expr.span);
            }
            _ => {}
        }
    }

    fn check_move_transfer(&mut self, expr: &HirExpr, ctx: &str) {
        if self.types.flags(expr.ty).has(TypeFlags::IS_COPY) || expr.ty == TypeInterner::ERROR {
            return;
        }
        match &expr.kind {
            HirExprKind::Local(_) => {
                self.diags.error(
                    "E0401",
                    format!(
                        "cannot implicitly copy non-Copy value of type {} in {ctx}; use explicit `move` (ADR-006)",
                        self.types.display(expr.ty)
                    ),
                    expr.span,
                );
            }
            HirExprKind::Field { .. } | HirExprKind::Index { .. } | HirExprKind::SliceIndex { .. } => {
                self.diags.error(
                    "E0401",
                    format!(
                        "cannot move non-Copy value of type {} out of field/index in {ctx}",
                        self.types.display(expr.ty)
                    ),
                    expr.span,
                );
            }
            _ => {}
        }
    }

    fn check_call_with_sig(
        &mut self,
        sig: &FnSig,
        args: &[CallArg],
        recv: Option<HirExpr>,
        sp: Span,
        label: &str,
    ) -> HirExpr {
        let total_args = args.len() + usize::from(recv.is_some());
        if total_args != sig.params.len() {
            self.diags.error(
                "E0061",
                format!(
                    "function '{label}' expects {} argument(s), found {total_args}",
                    sig.params.len()
                ),
                sp,
            );
        }

        let mut inout_locals: HashSet<LocalId> = HashSet::new();
        let mut let_locals: HashSet<LocalId> = HashSet::new();
        let mut hir_args = Vec::with_capacity(total_args);
        let mut arg_offset = 0usize;

        if let Some(r_expr) = recv {
            let (expected_mode, expected_ty) = sig
                .params
                .first()
                .copied()
                .unwrap_or((ParamMode::Let, TypeInterner::ERROR));
            self.expect_ty(expected_ty, r_expr.ty, r_expr.span);
            if expected_mode == ParamMode::Sink
                && !matches!(r_expr.kind, HirExprKind::Unary { op: UnaryOp::Move, .. })
            {
                self.check_move_transfer(&r_expr, "method receiver");
            }
            let r_root_local = peel_field_local(&r_expr);
            if let Some(lid) = r_root_local {
                if expected_mode == ParamMode::Inout {
                    if !self.locals[lid.0 as usize].mutable {
                        self.diags.error("E0384", "cannot call `inout self` method on immutable `const` variable", r_expr.span);
                    }
                    inout_locals.insert(lid);
                } else {
                    let_locals.insert(lid);
                }
            } else if expected_mode == ParamMode::Inout {
                self.diags.error("E0412", "`inout self` receiver must be a mutable variable place", r_expr.span);
            }
            let r_sp = r_expr.span;
            hir_args.push(HirCallArg {
                mode: expected_mode,
                expr: r_expr,
                span: r_sp,
            });
            arg_offset = 1;
        }

        for (i, arg) in args.iter().enumerate() {
            let (expected_mode, expected_ty) = sig
                .params
                .get(i + arg_offset)
                .copied()
                .unwrap_or((ParamMode::Let, TypeInterner::ERROR));
            let actual_move = arg.is_move;

            let e = self.check_expr(arg.expr, Some(expected_ty));
            self.expect_ty(expected_ty, e.ty, arg.span);

            if expected_mode == ParamMode::Sink && !actual_move {
                self.check_move_transfer(&e, "`sink` parameter");
            }

            if let Some(lid) = peel_field_local(&e) {
                if expected_mode == ParamMode::Inout {
                    if !self.locals[lid.0 as usize].mutable {
                        self.diags.error(
                            "E0384",
                            "cannot pass immutable `const` variable to `inout` parameter",
                            arg.span,
                        );
                    }
                    if !inout_locals.insert(lid) || let_locals.contains(&lid) {
                        self.diags.error(
                            "E0412",
                            "aliasing violation: overlapping `inout` projection in call (ADR-006)",
                            arg.span,
                        );
                    }
                } else {
                    if inout_locals.contains(&lid) {
                        self.diags.error(
                            "E0412",
                            "aliasing violation: variable already passed to `inout` in this call (ADR-006)",
                            arg.span,
                        );
                    }
                    let_locals.insert(lid);
                }
            } else if expected_mode == ParamMode::Inout {
                self.diags.error(
                    "E0412",
                    "`inout` argument must be a mutable variable place",
                    arg.span,
                );
            }

            let final_expr = if actual_move {
                self.record_move(&e);
                let ety = e.ty;
                HirExpr {
                    kind: HirExprKind::Unary {
                        op: UnaryOp::Move,
                        expr: Box::new(e),
                    },
                    ty: ety,
                    span: arg.span,
                }
            } else {
                e
            };

            hir_args.push(HirCallArg {
                mode: expected_mode,
                expr: final_expr,
                span: arg.span,
            });
        }

        HirExpr {
            kind: HirExprKind::Call {
                callee: sig.id,
                args: hir_args,
            },
            ty: sig.ret,
            span: sp,
        }
    }

    fn expect_ty(&mut self, expected: TypeId, found: TypeId, sp: Span) {
        if expected == found
            || expected == TypeInterner::ERROR
            || found == TypeInterner::ERROR
            || found == TypeInterner::NEVER
        {
            return;
        }
        self.diags.error(
            "E0308",
            format!(
                "mismatched types: expected {}, found {}",
                self.types.display(expected),
                self.types.display(found)
            ),
            sp,
        );
    }
}

fn expr_derived_from_local(expr: &HirExpr, locals: &[HirLocal]) -> bool {
    match &expr.kind {
        HirExprKind::SliceFromArray { .. }
        | HirExprKind::SliceFromGrow { .. }
        | HirExprKind::SliceFromStr { .. } => true,
        HirExprKind::Local(lid) => locals
            .get(lid.0 as usize)
            .map(|l| l.derived_from_local)
            .unwrap_or(false),
        HirExprKind::Call { args, .. } => {
            args.iter().any(|a| expr_derived_from_local(&a.expr, locals))
        }
        HirExprKind::If {
            then_block,
            else_block,
            ..
        } => {
            then_block
                .tail
                .as_deref()
                .is_some_and(|e| expr_derived_from_local(e, locals))
                || else_block
                    .as_ref()
                    .and_then(|b| b.tail.as_deref())
                    .is_some_and(|e| expr_derived_from_local(e, locals))
        }
        HirExprKind::Block(b) => b
            .tail
            .as_deref()
            .is_some_and(|e| expr_derived_from_local(e, locals)),
        _ => false,
    }
}

fn int_fits_type(val: u128, kind: &TypeKind) -> bool {
    match kind {
        TypeKind::I8 => val <= i8::MAX as u128,
        TypeKind::I16 => val <= i16::MAX as u128,
        TypeKind::I32 => val <= i32::MAX as u128,
        TypeKind::I64 | TypeKind::ISize => val <= i64::MAX as u128,
        TypeKind::U8 => val <= u8::MAX as u128,
        TypeKind::U16 => val <= u16::MAX as u128,
        TypeKind::U32 => val <= u32::MAX as u128,
        TypeKind::U64 | TypeKind::USize => val <= u64::MAX as u128,
        _ => true,
    }
}

fn int_fits_neg_type(val: u128, kind: &TypeKind) -> bool {
    match kind {
        TypeKind::I8 => val <= (i8::MAX as u128) + 1,
        TypeKind::I16 => val <= (i16::MAX as u128) + 1,
        TypeKind::I32 => val <= (i32::MAX as u128) + 1,
        TypeKind::I64 | TypeKind::ISize => val <= (i64::MAX as u128) + 1,
        _ => false,
    }
}

fn resolve_type_alias_rec(
    file: FileId,
    name: Symbol,
    ast: &Ast,
    decls: &HashMap<(FileId, Symbol), &TypeAliasDecl>,
    color: &mut HashMap<(FileId, Symbol), u8>,
    interner: &Interner,
    types: &mut TypeInterner,
    mod_env: &mut modules::ModuleEnv,
    diags: &mut DiagSink,
) -> TypeId {
    let key = (file, name);
    match color.get(&key).copied().unwrap_or(0) {
        1 => {
            if let Some(ta) = decls.get(&key) {
                diags.error("E0391", format!("cyclic type alias '{}'", interner.get(name)), ta.span);
            }
            return TypeInterner::ERROR;
        }
        2 => {
            return mod_env.local_aliases.get(&key).copied().unwrap_or(TypeInterner::ERROR);
        }
        _ => {}
    }
    let Some(ta) = decls.get(&key).copied() else {
        return TypeInterner::ERROR;
    };
    color.insert(key, 1);
    if let TypeAstKind::Named(target_sym) = ast.types[ta.ty.0 as usize].kind {
        let tkey = (file, target_sym);
        if decls.contains_key(&tkey) && color.get(&tkey).copied().unwrap_or(0) != 2 {
            let _ = resolve_type_alias_rec(
                file, target_sym, ast, decls, color, interner, types, mod_env, diags,
            );
        }
    }
    let resolved = resolve_type_ast(ast, ta.ty, interner, types, mod_env, diags);
    color.insert(key, 2);
    mod_env.local_aliases.insert(key, resolved);
    if ta.is_pub {
        mod_env.pub_aliases.insert(key, resolved);
    }
    resolved
}

fn eval_const_expr(
    ast: &Ast,
    eid: ExprId,
    expected: Option<TypeId>,
    types: &TypeInterner,
    mod_env: &modules::ModuleEnv,
    interner: &Interner,
    diags: &mut DiagSink,
) -> Option<(TypeId, ConstVal)> {
    let e = &ast.exprs[eid.0 as usize];
    match &e.kind {
        ExprKind::IntLit(v, suf) => {
            let ty = if let Some(s) = suf {
                types.by_name(interner.get(*s)).filter(|t| types.is_int(*t)).unwrap_or(TypeInterner::ERROR)
            } else {
                expected.filter(|t| types.is_int(*t)).unwrap_or(TypeInterner::I32)
            };
            if ty != TypeInterner::ERROR && !int_fits_type(*v, types.kind(ty)) {
                diags.error("E0008", format!("constant literal {v} out of range for {}", types.display(ty)), e.span);
            }
            Some((ty, ConstVal::Int(*v)))
        }
        ExprKind::FloatLit(v, suf) => {
            let ty = if let Some(s) = suf {
                types.by_name(interner.get(*s)).filter(|t| types.is_float(*t)).unwrap_or(TypeInterner::ERROR)
            } else {
                expected.filter(|t| types.is_float(*t)).unwrap_or(TypeInterner::F64)
            };
            Some((ty, ConstVal::Float(*v)))
        }
        ExprKind::BoolLit(b) => Some((TypeInterner::BOOL, ConstVal::Bool(*b))),
        ExprKind::CharLit(c) => Some((TypeInterner::CHAR, ConstVal::Char(*c))),
        ExprKind::Ident(sym) => {
            match mod_env.lookup_const(e.span.file, *sym) {
                modules::Lookup::Found((ty, val)) => Some((ty, val)),
                _ => None,
            }
        }
        ExprKind::Unary { op: UnaryOp::Neg, expr } => {
            if let ExprKind::IntLit(val, suf) = ast.exprs[expr.0 as usize].kind {
                let ty = if let Some(s) = suf {
                    types.by_name(interner.get(s)).filter(|t| types.is_signed_int(*t)).unwrap_or(TypeInterner::ERROR)
                } else {
                    expected.filter(|t| types.is_signed_int(*t)).unwrap_or(TypeInterner::I32)
                };
                if ty != TypeInterner::ERROR && !int_fits_neg_type(val, types.kind(ty)) {
                    diags.error("E0008", format!("constant literal -{val} out of range for {}", types.display(ty)), e.span);
                }
                return Some((ty, ConstVal::Int(0u128.wrapping_sub(val))));
            }
            let (ty, val) = eval_const_expr(ast, *expr, expected, types, mod_env, interner, diags)?;
            match val {
                ConstVal::Float(f) => Some((ty, ConstVal::Float(-f))),
                ConstVal::Int(i) => Some((ty, ConstVal::Int(0u128.wrapping_sub(i)))),
                _ => None,
            }
        }
        ExprKind::Unary { op: UnaryOp::Not, expr } => {
            let (ty, val) = eval_const_expr(ast, *expr, expected, types, mod_env, interner, diags)?;
            match val {
                ConstVal::Bool(b) => Some((ty, ConstVal::Bool(!b))),
                _ => None,
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            let (lty, lval) = eval_const_expr(ast, *lhs, expected, types, mod_env, interner, diags)?;
            let r_hint = if matches!(op, BinOp::And | BinOp::Or) {
                Some(TypeInterner::BOOL)
            } else {
                Some(lty)
            };
            let (_rty, rval) = eval_const_expr(ast, *rhs, r_hint, types, mod_env, interner, diags)?;
            let kind = types.kind(lty);
            let bits: u32 = match kind {
                TypeKind::I8 | TypeKind::U8 => 8,
                TypeKind::I16 | TypeKind::U16 => 16,
                TypeKind::I32 | TypeKind::U32 => 32,
                TypeKind::I64 | TypeKind::U64 | TypeKind::ISize | TypeKind::USize => 64,
                _ => 0,
            };
            let signed = types.is_signed_int(lty);
            let mask_u128 = |v: u128| -> u128 {
                if bits == 0 || bits >= 128 {
                    v
                } else {
                    v & ((1u128 << bits) - 1)
                }
            };
            let to_i128 = |v: u128| -> i128 {
                if bits == 0 || bits >= 128 {
                    v as i128
                } else {
                    let shift = 128 - bits;
                    ((v << shift) as i128) >> shift
                }
            };
            let int_range_check = |res_signed: i128, res_unsigned: u128, diags: &mut DiagSink| -> u128 {
                if bits == 0 {
                    return res_unsigned;
                }
                if signed {
                    let min_v = -(1i128 << (bits - 1));
                    let max_v = (1i128 << (bits - 1)) - 1;
                    if res_signed < min_v || res_signed > max_v {
                        diags.error("E0008", format!("constant expression overflows {}", types.display(lty)), e.span);
                    }
                    mask_u128(res_signed as u128)
                } else {
                    let max_v = (1u128 << bits) - 1;
                    if res_unsigned > max_v {
                        diags.error("E0008", format!("constant expression overflows {}", types.display(lty)), e.span);
                    }
                    mask_u128(res_unsigned)
                }
            };
            match (lval, rval) {
                (ConstVal::Int(a), ConstVal::Int(b)) => {
                    match op {
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            let res = if signed {
                                let sa = to_i128(a);
                                let sb = to_i128(b);
                                match op {
                                    BinOp::Eq => sa == sb,
                                    BinOp::Ne => sa != sb,
                                    BinOp::Lt => sa < sb,
                                    BinOp::Le => sa <= sb,
                                    BinOp::Gt => sa > sb,
                                    BinOp::Ge => sa >= sb,
                                    _ => unreachable!(),
                                }
                            } else {
                                let ua = mask_u128(a);
                                let ub = mask_u128(b);
                                match op {
                                    BinOp::Eq => ua == ub,
                                    BinOp::Ne => ua != ub,
                                    BinOp::Lt => ua < ub,
                                    BinOp::Le => ua <= ub,
                                    BinOp::Gt => ua > ub,
                                    BinOp::Ge => ua >= ub,
                                    _ => unreachable!(),
                                }
                            };
                            Some((TypeInterner::BOOL, ConstVal::Bool(res)))
                        }
                        BinOp::Add | BinOp::Sub | BinOp::Mul => {
                            let masked = if signed {
                                let sa = to_i128(a);
                                let sb = to_i128(b);
                                let r = match op {
                                    BinOp::Add => sa.wrapping_add(sb),
                                    BinOp::Sub => sa.wrapping_sub(sb),
                                    BinOp::Mul => sa.wrapping_mul(sb),
                                    _ => unreachable!(),
                                };
                                int_range_check(r, 0, diags)
                            } else {
                                let ua = mask_u128(a);
                                let ub = mask_u128(b);
                                let r = match op {
                                    BinOp::Add => ua.wrapping_add(ub),
                                    BinOp::Sub => {
                                        if ua < ub {
                                            diags.error("E0008", format!("constant expression underflows {}", types.display(lty)), e.span);
                                        }
                                        ua.wrapping_sub(ub)
                                    }
                                    BinOp::Mul => ua.wrapping_mul(ub),
                                    _ => unreachable!(),
                                };
                                if !matches!(op, BinOp::Sub) {
                                    int_range_check(0, r, diags)
                                } else {
                                    mask_u128(r)
                                }
                            };
                            Some((lty, ConstVal::Int(masked)))
                        }
                        BinOp::Div | BinOp::Rem => {
                            let raw_b = if signed { to_i128(b) as u128 } else { mask_u128(b) };
                            if raw_b == 0 {
                                diags.error("E0008", "division or remainder by zero in constant expression", e.span);
                                return None;
                            }
                            let masked = if signed {
                                let sa = to_i128(a);
                                let sb = to_i128(b);
                                let min_v = if bits > 0 { -(1i128 << (bits - 1)) } else { i128::MIN };
                                if sa == min_v && sb == -1 {
                                    diags.error("E0008", format!("constant expression overflows {}", types.display(lty)), e.span);
                                    return Some((lty, ConstVal::Int(mask_u128(sa as u128))));
                                }
                                let r = if *op == BinOp::Div { sa / sb } else { sa % sb };
                                mask_u128(r as u128)
                            } else {
                                let ua = mask_u128(a);
                                let ub = mask_u128(b);
                                let r = if *op == BinOp::Div { ua / ub } else { ua % ub };
                                mask_u128(r)
                            };
                            Some((lty, ConstVal::Int(masked)))
                        }
                        BinOp::BitAnd => Some((lty, ConstVal::Int(mask_u128(a & b)))),
                        BinOp::BitOr => Some((lty, ConstVal::Int(mask_u128(a | b)))),
                        BinOp::BitXor => Some((lty, ConstVal::Int(mask_u128(a ^ b)))),
                        BinOp::Shl | BinOp::Shr => {
                            let shift_amt = if signed {
                                let sb = to_i128(b);
                                if sb < 0 { u128::MAX } else { sb as u128 }
                            } else {
                                mask_u128(b)
                            };
                            if bits > 0 && shift_amt >= bits as u128 {
                                diags.error(
                                    "E0008",
                                    format!("constant shift count out of range for {}", types.display(lty)),
                                    e.span,
                                );
                                return Some((lty, ConstVal::Int(0)));
                            }
                            let sh = shift_amt as u32;
                            let res = match op {
                                BinOp::Shl => mask_u128(mask_u128(a).wrapping_shl(sh)),
                                BinOp::Shr if signed => mask_u128((to_i128(a) >> sh) as u128),
                                BinOp::Shr => mask_u128(mask_u128(a) >> sh),
                                _ => unreachable!(),
                            };
                            Some((lty, ConstVal::Int(res)))
                        }
                        _ => None,
                    }
                }
                (ConstVal::Float(a), ConstVal::Float(b)) => match op {
                    BinOp::Add => Some((lty, ConstVal::Float(a + b))),
                    BinOp::Sub => Some((lty, ConstVal::Float(a - b))),
                    BinOp::Mul => Some((lty, ConstVal::Float(a * b))),
                    BinOp::Div => Some((lty, ConstVal::Float(a / b))),
                    BinOp::Eq => Some((TypeInterner::BOOL, ConstVal::Bool(a == b))),
                    BinOp::Ne => Some((TypeInterner::BOOL, ConstVal::Bool(a != b))),
                    BinOp::Lt => Some((TypeInterner::BOOL, ConstVal::Bool(a < b))),
                    BinOp::Le => Some((TypeInterner::BOOL, ConstVal::Bool(a <= b))),
                    BinOp::Gt => Some((TypeInterner::BOOL, ConstVal::Bool(a > b))),
                    BinOp::Ge => Some((TypeInterner::BOOL, ConstVal::Bool(a >= b))),
                    _ => None,
                },
                (ConstVal::Bool(a), ConstVal::Bool(b)) => match op {
                    BinOp::And => Some((TypeInterner::BOOL, ConstVal::Bool(a && b))),
                    BinOp::Or => Some((TypeInterner::BOOL, ConstVal::Bool(a || b))),
                    BinOp::Eq => Some((TypeInterner::BOOL, ConstVal::Bool(a == b))),
                    BinOp::Ne => Some((TypeInterner::BOOL, ConstVal::Bool(a != b))),
                    _ => None,
                },
                (ConstVal::Char(a), ConstVal::Char(b)) => match op {
                    BinOp::Eq => Some((TypeInterner::BOOL, ConstVal::Bool(a == b))),
                    BinOp::Ne => Some((TypeInterner::BOOL, ConstVal::Bool(a != b))),
                    BinOp::Lt => Some((TypeInterner::BOOL, ConstVal::Bool(a < b))),
                    BinOp::Le => Some((TypeInterner::BOOL, ConstVal::Bool(a <= b))),
                    BinOp::Gt => Some((TypeInterner::BOOL, ConstVal::Bool(a > b))),
                    BinOp::Ge => Some((TypeInterner::BOOL, ConstVal::Bool(a >= b))),
                    _ => None,
                },
                _ => None,
            }
        }
        _ => None,
    }
}

fn peel_field_local(expr: &HirExpr) -> Option<LocalId> {
    let mut cur = expr;
    loop {
        match &cur.kind {
            HirExprKind::Local(lid) => return Some(*lid),
            HirExprKind::Field { base, .. } => cur = base,
            _ => return None,
        }
    }
}

fn const_val_to_hir(val: &ConstVal, ty: TypeId, sp: Span) -> HirExpr {
    let kind = match val {
        ConstVal::Int(v) => HirExprKind::IntLit(*v),
        ConstVal::Float(f) => HirExprKind::FloatLit(*f),
        ConstVal::Bool(b) => HirExprKind::BoolLit(*b),
        ConstVal::Char(c) => HirExprKind::CharLit(*c),
    };
    HirExpr { kind, ty, span: sp }
}

fn block_has_value_return(ast: &Ast, bid: BlockId) -> bool {
    let b = &ast.blocks[bid.0 as usize];
    if b.tail.is_some() {
        return true;
    }
    for &sid in &b.stmts {
        match &ast.stmts[sid.0 as usize].kind {
            StmtKind::Return(Some(_)) => return true,
            StmtKind::Expr(eid) if expr_has_value_return(ast, *eid) => return true,
            _ => {}
        }
    }
    false
}

fn expr_has_value_return(ast: &Ast, eid: ExprId) -> bool {
    match &ast.exprs[eid.0 as usize].kind {
        ExprKind::If { then_block, else_block, .. } => {
            block_has_value_return(ast, *then_block)
                || else_block.is_some_and(|eb| block_has_value_return(ast, eb))
        }
        ExprKind::Match { arms, .. } => arms.iter().any(|a| block_has_value_return(ast, a.body)),
        ExprKind::While { body, .. }
        | ExprKind::Loop { body }
        | ExprKind::ForRange { body, .. }
        | ExprKind::For { body, .. }
        | ExprKind::Unsafe { body }
        | ExprKind::Block(body) => block_has_value_return(ast, *body),
        _ => false,
    }
}

fn collect_block_calls(ast: &Ast, bid: BlockId, out: &mut Vec<Symbol>) {
    let b = &ast.blocks[bid.0 as usize];
    for &sid in &b.stmts {
        match &ast.stmts[sid.0 as usize].kind {
            StmtKind::VarDecl { init: Some(e), .. }
            | StmtKind::Const { init: e, .. }
            | StmtKind::Expr(e)
            | StmtKind::Return(Some(e)) => collect_expr_calls(ast, *e, out),
            StmtKind::Assign { index, value, .. } => {
                if let Some(i) = index { collect_expr_calls(ast, *i, out); }
                collect_expr_calls(ast, *value, out);
            }
            StmtKind::DerefAssign { ptr, value, .. } => {
                collect_expr_calls(ast, *ptr, out);
                collect_expr_calls(ast, *value, out);
            }
            _ => {}
        }
    }
    if let Some(t) = b.tail {
        collect_expr_calls(ast, t, out);
    }
}

fn collect_expr_calls(ast: &Ast, eid: ExprId, out: &mut Vec<Symbol>) {
    match &ast.exprs[eid.0 as usize].kind {
        ExprKind::Call { callee, args, .. } => {
            out.push(*callee);
            for a in args { collect_expr_calls(ast, a.expr, out); }
        }
        ExprKind::MethodCall { receiver, method, args } => {
            out.push(*method);
            collect_expr_calls(ast, *receiver, out);
            for a in args { collect_expr_calls(ast, a.expr, out); }
        }
        ExprKind::StructLit { fields, .. } => {
            for f in fields { collect_expr_calls(ast, f.expr, out); }
        }
        ExprKind::Field { base, .. }
        | ExprKind::Unary { expr: base, .. }
        | ExprKind::Try(base)
        | ExprKind::Cast { expr: base, .. } => {
            collect_expr_calls(ast, *base, out);
        }
        ExprKind::ArrayLit(els) => {
            for &x in els { collect_expr_calls(ast, x, out); }
        }
        ExprKind::ArrayRepeat { value, .. } => collect_expr_calls(ast, *value, out),
        ExprKind::Index { base, index } | ExprKind::Binary { lhs: base, rhs: index, .. } => {
            collect_expr_calls(ast, *base, out);
            collect_expr_calls(ast, *index, out);
        }
        ExprKind::If { cond, then_block, else_block } => {
            collect_expr_calls(ast, *cond, out);
            collect_block_calls(ast, *then_block, out);
            if let Some(eb) = else_block { collect_block_calls(ast, *eb, out); }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_expr_calls(ast, *scrutinee, out);
            for a in arms { collect_block_calls(ast, a.body, out); }
        }
        ExprKind::While { cond, body } => {
            collect_expr_calls(ast, *cond, out);
            collect_block_calls(ast, *body, out);
        }
        ExprKind::Loop { body } | ExprKind::Unsafe { body } | ExprKind::Block(body) => {
            collect_block_calls(ast, *body, out);
        }
        ExprKind::ForRange { start, end, body, .. } => {
            collect_expr_calls(ast, *start, out);
            collect_expr_calls(ast, *end, out);
            collect_block_calls(ast, *body, out);
        }
        ExprKind::For { body, .. } => collect_block_calls(ast, *body, out),
        ExprKind::InterpStr(parts) => {
            for p in parts {
                if let InterpPart::Expr(ex) = p { collect_expr_calls(ast, *ex, out); }
            }
        }
        _ => {}
    }
}

fn collect_hir_stmt_calls(s: &HirStmt, out: &mut Vec<FuncId>) {
    match s {
        HirStmt::Let { init, .. } => collect_hir_expr_calls(init, out),
        HirStmt::Assign { index, value, .. } => {
            if let Some(ix) = index {
                collect_hir_expr_calls(ix, out);
            }
            collect_hir_expr_calls(value, out);
        }
        HirStmt::Expr(e) => collect_hir_expr_calls(e, out),
        HirStmt::Return(Some(e), _) => collect_hir_expr_calls(e, out),
        HirStmt::Return(None, _) | HirStmt::Break(_) | HirStmt::Continue(_) => {}
    }
}

fn collect_hir_block_calls(b: &HirBlock, out: &mut Vec<FuncId>) {
    for s in &b.stmts {
        collect_hir_stmt_calls(s, out);
    }
    if let Some(ref t) = b.tail {
        collect_hir_expr_calls(t, out);
    }
}

fn collect_hir_expr_calls(e: &HirExpr, out: &mut Vec<FuncId>) {
    match &e.kind {
        HirExprKind::FnAddr { callee } => {
            out.push(*callee);
        }
        HirExprKind::Call { callee, args } => {
            out.push(*callee);
            for a in args {
                collect_hir_expr_calls(&a.expr, out);
            }
        }
        HirExprKind::StructLit { fields, .. } => {
            for f in fields {
                collect_hir_expr_calls(f, out);
            }
        }
        HirExprKind::ArrayLit { elems: els, .. } | HirExprKind::EnumLit { fields: els, .. } => {
            for x in els {
                collect_hir_expr_calls(x, out);
            }
        }
        HirExprKind::Print { args, .. } => {
            for x in args {
                collect_hir_expr_calls(x, out);
            }
        }
        HirExprKind::Field { base, .. }
        | HirExprKind::SliceFromStr { str_expr: base, .. }
        | HirExprKind::PtrDeref { ptr: base, .. }
        | HirExprKind::PtrRead { ptr: base, .. }
        | HirExprKind::DropInPlace { ptr: base, .. }
        | HirExprKind::PtrIsNull { ptr: base }
        | HirExprKind::Unary { expr: base, .. }
        | HirExprKind::Cast { expr: base, .. }
        | HirExprKind::SliceLen { slice: base }
        | HirExprKind::SlicePtr { slice: base } => {
            collect_hir_expr_calls(base, out);
        }
        HirExprKind::Index { base, index, .. }
        | HirExprKind::SliceIndex { slice: base, index, .. }
        | HirExprKind::SliceFromRawParts { ptr: base, len: index }
        | HirExprKind::PtrStore { ptr: base, value: index, .. }
        | HirExprKind::PtrAdd { ptr: base, offset: index, .. }
        | HirExprKind::Binary { lhs: base, rhs: index, .. }
        | HirExprKind::WrappingBinary { lhs: base, rhs: index, .. } => {
            collect_hir_expr_calls(base, out);
            collect_hir_expr_calls(index, out);
        }
        HirExprKind::SliceStore { index, value, .. } => {
            collect_hir_expr_calls(index, out);
            collect_hir_expr_calls(value, out);
        }
        HirExprKind::If { cond, then_block, else_block } => {
            collect_hir_expr_calls(cond, out);
            collect_hir_block_calls(then_block, out);
            if let Some(ref eb) = else_block {
                collect_hir_block_calls(eb, out);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_hir_expr_calls(scrutinee, out);
            for a in arms {
                collect_hir_block_calls(&a.body, out);
            }
        }
        HirExprKind::While { cond, body } => {
            collect_hir_expr_calls(cond, out);
            collect_hir_block_calls(body, out);
        }
        HirExprKind::ForLoop { cond, step, body } => {
            collect_hir_expr_calls(cond, out);
            collect_hir_stmt_calls(step, out);
            collect_hir_block_calls(body, out);
        }
        HirExprKind::Loop { body } | HirExprKind::Unsafe { body } | HirExprKind::Block(body) => {
            collect_hir_block_calls(body, out);
        }
        HirExprKind::IntLit(_)
        | HirExprKind::FloatLit(_)
        | HirExprKind::BoolLit(_)
        | HirExprKind::CharLit(_)
        | HirExprKind::UnitLit
        | HirExprKind::StrLit(_)
        | HirExprKind::Local(_)
        | HirExprKind::AddrOf { .. }
        | HirExprKind::SliceFromArray { .. }
        | HirExprKind::SliceFromGrow { .. }
        | HirExprKind::Error => {}
    }
}
