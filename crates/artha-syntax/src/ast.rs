//! Arena-backed AST (ADR-005, ADR-006, ADR-007).

use crate::{FileId, Span, Symbol};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ExprId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct StmtId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct BlockId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TypeAstId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ParamPass {
    Let,
    Inout,
    Sink,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CallArgMode {
    Let,
    Inout,
    Move,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReprKind {
    Artha,
    C,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
    Move,
    Deref,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Clone, Debug)]
pub struct TypeAst {
    pub kind: TypeAstKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum TypeAstKind {
    Named(Symbol),
    GenericApp { name: Symbol, args: Vec<TypeAstId> },
    Unit,
    Never,
    Array { elem: TypeAstId, len: u64 },
    GrowArray { elem: TypeAstId },
    Slice { elem: TypeAstId, mutable: bool },
    RawPtr { mutable: bool, inner: TypeAstId },
    Error,
}

#[derive(Clone, Debug)]
pub struct FieldDecl {
    pub is_pub: bool,
    pub name: Symbol,
    pub ty: TypeAstId,
    pub width_override: Option<Symbol>,
    pub default: Option<ExprId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct VariantDecl {
    pub name: Symbol,
    pub fields: Vec<TypeAstId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct EnumDecl {
    pub is_pub: bool,
    pub name: Symbol,
    pub type_params: Vec<Symbol>,
    pub variants: Vec<VariantDecl>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ImplDecl {
    pub type_params: Vec<Symbol>,
    pub target: Symbol,
    pub target_args: Vec<TypeAstId>,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum PatternAst {
    Wildcard,
    Bool(bool),
    Int(i128),
    Variant {
        enum_name: Symbol,
        type_args: Vec<TypeAstId>,
        variant: Symbol,
        bindings: Vec<Symbol>, // `_` stored as interned "_"
    },
}

#[derive(Clone, Debug)]
pub struct MatchArmAst {
    pub pat: PatternAst,
    pub body: BlockId,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LinkLib {
    System(String),
    Native(String),
}

#[derive(Clone, Debug)]
pub struct StructDecl {
    pub is_pub: bool,
    pub repr: ReprKind,
    pub unsafe_send: bool,
    pub name: Symbol,
    pub type_params: Vec<Symbol>,
    pub interfaces: Vec<Symbol>,
    pub fields: Vec<FieldDecl>,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct TypeAliasDecl {
    pub is_pub: bool,
    pub name: Symbol,
    pub ty: TypeAstId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ConstDecl {
    pub is_pub: bool,
    pub ty: Option<TypeAstId>,
    pub name: Symbol,
    pub width_override: Option<Symbol>,
    pub init: ExprId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ParamAst {
    pub mode: ParamPass,
    pub name: Symbol,
    pub ty: TypeAstId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FnDecl {
    pub is_pub: bool,
    pub is_extern_c: bool,
    pub no_mangle: bool,
    pub name: Symbol,
    pub type_params: Vec<Symbol>,
    pub params: Vec<ParamAst>,
    pub ret: Option<TypeAstId>,
    pub body: Option<BlockId>,
    pub is_mono_instance: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct BlockAst {
    pub stmts: Vec<StmtId>,
    pub tail: Option<ExprId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct StmtAst {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ForStepKind {
    Inc,
    Dec,
    Add(ExprId),
    Sub(ExprId),
}

#[derive(Clone, Debug)]
pub struct ForStepAst {
    pub var: Symbol,
    pub kind: ForStepKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ForSpecAst {
    Single(ExprId),
    CountStep {
        end: ExprId,
        step: ForStepAst,
    },
    RangeStep {
        start: ExprId,
        end: ExprId,
        step: ForStepAst,
    },
}

#[derive(Clone, Debug)]
pub enum InterpPart {
    Lit(Vec<u8>),
    Expr(ExprId),
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    VarDecl {
        is_const: bool,
        ty: Option<TypeAstId>,
        name: Symbol,
        width_override: Option<Symbol>,
        init: Option<ExprId>,
    },
    Const {
        name: Symbol,
        ty: Option<TypeAstId>,
        init: ExprId,
    },
    Assign {
        target: Symbol,
        ty: Option<TypeAstId>,
        fields: Vec<Symbol>,
        index: Option<ExprId>,
        op: AssignOp,
        value: ExprId,
    },
    IncDec {
        target: Symbol,
        fields: Vec<Symbol>,
        index: Option<ExprId>,
        is_inc: bool,
    },
    DerefAssign {
        ptr: ExprId,
        op: AssignOp,
        value: ExprId,
    },
    Expr(ExprId),
    Return(Option<ExprId>),
    Break,
    Continue,
}

#[derive(Clone, Debug)]
pub struct CallArg {
    pub is_move: bool,
    pub expr: ExprId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FieldInit {
    pub name: Symbol,
    pub expr: ExprId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ExprAst {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    IntLit(u128, Option<Symbol>),
    FloatLit(f64, Option<Symbol>),
    BoolLit(bool),
    CharLit(char),
    StrLit(Symbol),
    InterpStr(Vec<InterpPart>),
    MapLit(Vec<(ExprId, ExprId)>),
    UnitLit,
    Ident(Symbol),
    GenericRef {
        name: Symbol,
        type_args: Vec<TypeAstId>,
    },
    StructLit {
        name: Symbol,
        type_args: Vec<TypeAstId>,
        fields: Vec<FieldInit>,
    },
    Field {
        base: ExprId,
        field: Symbol,
    },
    ArrayLit(Vec<ExprId>),
    ArrayRepeat {
        value: ExprId,
        len: u64,
    },
    Index {
        base: ExprId,
        index: ExprId,
    },
    MethodCall {
        receiver: ExprId,
        method: Symbol,
        args: Vec<CallArg>,
    },
    Unary {
        op: UnaryOp,
        expr: ExprId,
    },
    Binary {
        op: BinOp,
        lhs: ExprId,
        rhs: ExprId,
    },
    Cast {
        expr: ExprId,
        ty: TypeAstId,
    },
    Call {
        callee: Symbol,
        type_args: Vec<TypeAstId>,
        args: Vec<CallArg>,
    },
    If {
        cond: ExprId,
        then_block: BlockId,
        else_block: Option<BlockId>,
    },
    Match {
        scrutinee: ExprId,
        arms: Vec<MatchArmAst>,
    },
    While {
        cond: ExprId,
        body: BlockId,
    },
    Loop {
        body: BlockId,
    },
    ForRange {
        var: Symbol,
        start: ExprId,
        end: ExprId,
        inclusive: bool,
        body: BlockId,
    },
    For {
        var: Symbol,
        spec: ForSpecAst,
        body: BlockId,
    },
    Unsafe {
        body: BlockId,
    },
    Try(ExprId),
    Block(BlockId),
    Error,
}

#[derive(Clone, Debug)]
pub struct ImportDecl {
    pub path: Vec<Symbol>,
    pub alias: Option<Symbol>,
    /// Optional selective import list: `(original_name, optional_local_alias)`.
    pub items: Option<Vec<(Symbol, Option<Symbol>)>>,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct Ast {
    pub imports: Vec<ImportDecl>,
    pub link_libs: Vec<LinkLib>,
    /// Per-file `#[link(...)]` declarations so dead-code elimination can drop
    /// native shims and system libraries whose `extern "C"` symbols are unreachable.
    pub file_link_libs: Vec<(FileId, LinkLib)>,
    pub module_aliases: Vec<(FileId, Symbol, FileId)>,
    /// `(importer_file, target_file, selective_items)` — recorded for every import edge,
    /// including already-visited diamond/circular imports.
    pub module_imports: Vec<(FileId, FileId, Option<Vec<(Symbol, Option<Symbol>)>>, Span)>,
    pub type_aliases: Vec<TypeAliasDecl>,
    pub consts: Vec<ConstDecl>,
    pub structs: Vec<StructDecl>,
    pub enums: Vec<EnumDecl>,
    pub impls: Vec<ImplDecl>,
    pub fns: Vec<FnDecl>,
    pub blocks: Vec<BlockAst>,
    pub stmts: Vec<StmtAst>,
    pub exprs: Vec<ExprAst>,
    pub types: Vec<TypeAst>,
}

impl Ast {
    pub fn add_expr(&mut self, kind: ExprKind, span: Span) -> ExprId {
        let id = ExprId(self.exprs.len() as u32);
        self.exprs.push(ExprAst { kind, span });
        id
    }

    pub fn add_stmt(&mut self, kind: StmtKind, span: Span) -> StmtId {
        let id = StmtId(self.stmts.len() as u32);
        self.stmts.push(StmtAst { kind, span });
        id
    }

    pub fn add_block(&mut self, block: BlockAst) -> BlockId {
        let id = BlockId(self.blocks.len() as u32);
        self.blocks.push(block);
        id
    }

    pub fn add_type(&mut self, kind: TypeAstKind, span: Span) -> TypeAstId {
        let id = TypeAstId(self.types.len() as u32);
        self.types.push(TypeAst { kind, span });
        id
    }

    pub fn node_count(&self) -> usize {
        self.imports.len()
            + self.type_aliases.len()
            + self.consts.len()
            + self.structs.len()
            + self.enums.len()
            + self.impls.len()
            + self.fns.len()
            + self.blocks.len()
            + self.stmts.len()
            + self.exprs.len()
            + self.types.len()
    }

    /// Appends another parsed module's declarations into `self`, rebasing all arena IDs.
    pub fn merge_from(&mut self, other: Ast) {
        let bo = self.blocks.len() as u32;
        let so = self.stmts.len() as u32;
        let eo = self.exprs.len() as u32;
        let to = self.types.len() as u32;
        let mb = |id: BlockId| BlockId(id.0 + bo);
        let ms = |id: StmtId| StmtId(id.0 + so);
        let me = |id: ExprId| ExprId(id.0 + eo);
        let mt = |id: TypeAstId| TypeAstId(id.0 + to);

        self.module_aliases.extend(other.module_aliases);
        self.module_imports.extend(other.module_imports);
        for lib in other.link_libs {
            if !self.link_libs.contains(&lib) {
                self.link_libs.push(lib);
            }
        }
        for fl in other.file_link_libs {
            if !self.file_link_libs.contains(&fl) {
                self.file_link_libs.push(fl);
            }
        }

        for mut sd in other.structs {
            for f in &mut sd.fields {
                f.ty = mt(f.ty);
                if let Some(d) = &mut f.default {
                    *d = me(*d);
                }
            }
            for m in &mut sd.methods {
                for p in &mut m.params {
                    p.ty = mt(p.ty);
                }
                if let Some(r) = &mut m.ret {
                    *r = mt(*r);
                }
                if let Some(b) = &mut m.body {
                    *b = mb(*b);
                }
            }
            self.structs.push(sd);
        }
        for mut ta in other.type_aliases {
            ta.ty = mt(ta.ty);
            self.type_aliases.push(ta);
        }
        for mut c in other.consts {
            if let Some(t) = &mut c.ty {
                *t = mt(*t);
            }
            c.init = me(c.init);
            self.consts.push(c);
        }
        for mut ed in other.enums {
            for v in &mut ed.variants {
                for ft in &mut v.fields {
                    *ft = mt(*ft);
                }
            }
            self.enums.push(ed);
        }
        let rebase_fn = |fd: &mut FnDecl| {
            for p in &mut fd.params {
                p.ty = mt(p.ty);
            }
            if let Some(r) = &mut fd.ret {
                *r = mt(*r);
            }
            if let Some(b) = &mut fd.body {
                *b = mb(*b);
            }
        };
        for mut imp in other.impls {
            for ta in &mut imp.target_args {
                *ta = mt(*ta);
            }
            for m in &mut imp.methods {
                rebase_fn(m);
            }
            self.impls.push(imp);
        }
        for mut fd in other.fns {
            rebase_fn(&mut fd);
            self.fns.push(fd);
        }
        for mut b in other.blocks {
            for s in &mut b.stmts {
                *s = ms(*s);
            }
            if let Some(t) = &mut b.tail {
                *t = me(*t);
            }
            self.blocks.push(b);
        }
        for mut s in other.stmts {
            match &mut s.kind {
                StmtKind::VarDecl { ty, init, .. } => {
                    if let Some(t) = ty { *t = mt(*t); }
                    if let Some(e) = init { *e = me(*e); }
                }
                StmtKind::Const { ty, init, .. } => {
                    if let Some(t) = ty { *t = mt(*t); }
                    *init = me(*init);
                }
                StmtKind::Assign { ty, index, value, .. } => {
                    if let Some(t) = ty { *t = mt(*t); }
                    if let Some(i) = index { *i = me(*i); }
                    *value = me(*value);
                }
                StmtKind::IncDec { index, .. } => {
                    if let Some(i) = index { *i = me(*i); }
                }
                StmtKind::DerefAssign { ptr, value, .. } => {
                    *ptr = me(*ptr);
                    *value = me(*value);
                }
                StmtKind::Expr(e) => *e = me(*e),
                StmtKind::Return(eo) => {
                    if let Some(e) = eo { *e = me(*e); }
                }
                StmtKind::Break | StmtKind::Continue => {}
            }
            self.stmts.push(s);
        }
        for mut e in other.exprs {
            match &mut e.kind {
                ExprKind::StructLit { type_args, fields, .. } => {
                    for ta in type_args { *ta = mt(*ta); }
                    for f in fields { f.expr = me(f.expr); }
                }
                ExprKind::GenericRef { type_args, .. } => {
                    for ta in type_args { *ta = mt(*ta); }
                }
                ExprKind::Field { base, .. } => *base = me(*base),
                ExprKind::ArrayLit(els) => {
                    for x in els { *x = me(*x); }
                }
                ExprKind::ArrayRepeat { value, .. } => *value = me(*value),
                ExprKind::Index { base, index } => {
                    *base = me(*base);
                    *index = me(*index);
                }
                ExprKind::MethodCall { receiver, args, .. } => {
                    *receiver = me(*receiver);
                    for a in args { a.expr = me(a.expr); }
                }
                ExprKind::Unary { expr, .. } | ExprKind::Try(expr) => *expr = me(*expr),
                ExprKind::Binary { lhs, rhs, .. } => {
                    *lhs = me(*lhs);
                    *rhs = me(*rhs);
                }
                ExprKind::Cast { expr, ty } => {
                    *expr = me(*expr);
                    *ty = mt(*ty);
                }
                ExprKind::Call { type_args, args, .. } => {
                    for ta in type_args { *ta = mt(*ta); }
                    for a in args { a.expr = me(a.expr); }
                }
                ExprKind::If { cond, then_block, else_block } => {
                    *cond = me(*cond);
                    *then_block = mb(*then_block);
                    if let Some(eb) = else_block { *eb = mb(*eb); }
                }
                ExprKind::Match { scrutinee, arms } => {
                    *scrutinee = me(*scrutinee);
                    for arm in arms {
                        if let PatternAst::Variant { type_args, .. } = &mut arm.pat {
                            for ta in type_args { *ta = mt(*ta); }
                        }
                        arm.body = mb(arm.body);
                    }
                }
                ExprKind::While { cond, body } => {
                    *cond = me(*cond);
                    *body = mb(*body);
                }
                ExprKind::Loop { body } | ExprKind::Unsafe { body } | ExprKind::Block(body) => {
                    *body = mb(*body);
                }
                ExprKind::ForRange { start, end, body, .. } => {
                    *start = me(*start);
                    *end = me(*end);
                    *body = mb(*body);
                }
                ExprKind::For { spec, body, .. } => {
                    match spec {
                        ForSpecAst::Single(e) => *e = me(*e),
                        ForSpecAst::CountStep { end, step } => {
                            *end = me(*end);
                            if let ForStepKind::Add(e) | ForStepKind::Sub(e) = &mut step.kind {
                                *e = me(*e);
                            }
                        }
                        ForSpecAst::RangeStep { start, end, step } => {
                            *start = me(*start);
                            *end = me(*end);
                            if let ForStepKind::Add(e) | ForStepKind::Sub(e) = &mut step.kind {
                                *e = me(*e);
                            }
                        }
                    }
                    *body = mb(*body);
                }
                ExprKind::InterpStr(parts) => {
                    for p in parts {
                        if let InterpPart::Expr(ex) = p {
                            *ex = me(*ex);
                        }
                    }
                }
                ExprKind::MapLit(pairs) => {
                    for (k, v) in pairs {
                        *k = me(*k);
                        *v = me(*v);
                    }
                }
                ExprKind::IntLit(..)
                | ExprKind::FloatLit(..)
                | ExprKind::BoolLit(_)
                | ExprKind::CharLit(_)
                | ExprKind::StrLit(_)
                | ExprKind::UnitLit
                | ExprKind::Ident(_)
                | ExprKind::Error => {}
            }
            self.exprs.push(e);
        }
        for mut t in other.types {
            match &mut t.kind {
                TypeAstKind::GenericApp { args, .. } => {
                    for a in args { *a = mt(*a); }
                }
                TypeAstKind::Array { elem, .. }
                | TypeAstKind::GrowArray { elem }
                | TypeAstKind::Slice { elem, .. }
                | TypeAstKind::RawPtr { inner: elem, .. } => *elem = mt(*elem),
                TypeAstKind::Named(_) | TypeAstKind::Unit | TypeAstKind::Never | TypeAstKind::Error => {}
            }
            self.types.push(t);
        }
    }
}
