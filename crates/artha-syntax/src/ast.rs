//! Arena-backed AST (ADR-005, ADR-006, ADR-007).

use crate::{Span, Symbol};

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
    Slice { elem: TypeAstId, mutable: bool },
    RawPtr { mutable: bool, inner: TypeAstId },
    Error,
}

#[derive(Clone, Debug)]
pub struct FieldDecl {
    pub is_pub: bool,
    pub name: Symbol,
    pub ty: TypeAstId,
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

#[derive(Clone, Debug)]
pub struct StructDecl {
    pub is_pub: bool,
    pub repr: ReprKind,
    pub name: Symbol,
    pub type_params: Vec<Symbol>,
    pub fields: Vec<FieldDecl>,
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
pub enum StmtKind {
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
    StrLit(Symbol),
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
    Unsafe {
        body: BlockId,
    },
    Block(BlockId),
    Error,
}

#[derive(Debug, Default)]
pub struct Ast {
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
        self.structs.len()
            + self.enums.len()
            + self.impls.len()
            + self.fns.len()
            + self.blocks.len()
            + self.stmts.len()
            + self.exprs.len()
            + self.types.len()
    }
}
