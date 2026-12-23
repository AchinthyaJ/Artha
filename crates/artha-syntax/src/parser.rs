//! Hand-written LL(1) recursive-descent + Pratt expression parser (ADR-005, ADR-007).
//!
//! Enforces `MAX_PARSE_DEPTH` on all recursive entry points so pathological inputs
//! produce clean diagnostics instead of stack overflows (Correction 6).

use crate::ast::*;
use crate::lexer::{decode_int_literal, TokenKind, TokenStream};
use crate::{DiagSink, Interner, Span, MAX_PARSE_DEPTH};

pub fn parse(
    tokens: &TokenStream,
    source: &str,
    interner: &mut Interner,
    diags: &mut DiagSink,
) -> Ast {
    let mut p = Parser {
        tokens,
        source,
        interner,
        diags,
        pos: 0,
        depth: 0,
        ast: Ast::default(),
    };
    p.parse_program();
    p.ast
}

struct Parser<'a> {
    tokens: &'a TokenStream,
    source: &'a str,
    interner: &'a mut Interner,
    diags: &'a mut DiagSink,
    pos: usize,
    depth: u32,
    ast: Ast,
}

impl<'a> Parser<'a> {
    #[inline]
    fn peek(&self) -> TokenKind {
        self.tokens
            .kinds
            .get(self.pos)
            .copied()
            .unwrap_or(TokenKind::Eof)
    }

    #[inline]
    fn peek_at(&self, offset: usize) -> TokenKind {
        self.tokens
            .kinds
            .get(self.pos + offset)
            .copied()
            .unwrap_or(TokenKind::Eof)
    }

    #[inline]
    fn span(&self) -> Span {
        let idx = self.pos.min(self.tokens.len().saturating_sub(1));
        self.tokens.span(idx)
    }

    #[inline]
    fn text(&self, idx: usize) -> &'a str {
        self.tokens.text(idx, self.source)
    }

    #[inline]
    fn bump(&mut self) -> (TokenKind, usize, Span) {
        let idx = self.pos.min(self.tokens.len().saturating_sub(1));
        let kind = self.tokens.kind(idx);
        let span = self.tokens.span(idx);
        if kind != TokenKind::Eof {
            self.pos += 1;
        }
        (kind, idx, span)
    }

    fn eat(&mut self, expected: TokenKind) -> bool {
        if self.peek() == expected {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: TokenKind, label: &str) -> Option<(usize, Span)> {
        if self.peek() == expected {
            let (_, idx, span) = self.bump();
            Some((idx, span))
        } else {
            let sp = self.span();
            self.diags.error(
                "E0010",
                format!("expected {label}, found {:?}", self.peek()),
                sp,
            );
            None
        }
    }

    fn enter_depth(&mut self, sp: Span) -> bool {
        if self.depth >= MAX_PARSE_DEPTH {
            self.diags.error(
                "E0011",
                format!("maximum parser nesting depth exceeded (MAX_PARSE_DEPTH = {MAX_PARSE_DEPTH})"),
                sp,
            );
            false
        } else {
            self.depth += 1;
            true
        }
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn sync_item(&mut self) {
        while !matches!(
            self.peek(),
            TokenKind::Eof
                | TokenKind::Hash
                | TokenKind::KwFn
                | TokenKind::KwStruct
                | TokenKind::KwPub
                | TokenKind::KwExtern
                | TokenKind::RBrace
        ) {
            self.bump();
        }
        if self.peek() == TokenKind::RBrace {
            self.bump();
        }
    }

    fn sync_stmt(&mut self) {
        while !matches!(
            self.peek(),
            TokenKind::Eof
                | TokenKind::Semicolon
                | TokenKind::RBrace
                | TokenKind::KwLet
                | TokenKind::KwReturn
                | TokenKind::KwIf
                | TokenKind::KwWhile
                | TokenKind::KwLoop
                | TokenKind::KwFor
                | TokenKind::KwBreak
                | TokenKind::KwContinue
        ) {
            self.bump();
        }
        if self.peek() == TokenKind::Semicolon {
            self.bump();
        }
    }

    fn parse_program(&mut self) {
        while self.peek() != TokenKind::Eof {
            let before = self.pos;
            self.parse_item();
            if self.pos == before && self.peek() != TokenKind::Eof {
                self.bump();
            }
        }
    }

    fn parse_attrs(&mut self) -> (bool /* no_mangle */, ReprKind) {
        let mut no_mangle = false;
        let mut repr = ReprKind::Artha;
        while self.eat(TokenKind::Hash) {
            let sp = self.span();
            if self.expect(TokenKind::LBracket, "'['").is_none() {
                break;
            }
            if let Some((idx, _)) = self.expect(TokenKind::Ident, "attribute name") {
                match self.text(idx) {
                    "no_mangle" => no_mangle = true,
                    "repr" => {
                        if self.expect(TokenKind::LParen, "'('").is_some() {
                            if let Some((r_idx, r_sp)) = self.expect(TokenKind::Ident, "repr kind") {
                                match self.text(r_idx) {
                                    "C" => repr = ReprKind::C,
                                    "artha" => repr = ReprKind::Artha,
                                    other => self.diags.error(
                                        "E0020",
                                        format!("unknown repr '{other}' (supported: C, artha)"),
                                        r_sp,
                                    ),
                                }
                            }
                            self.expect(TokenKind::RParen, "')'");
                        }
                    }
                    other => self.diags.error(
                        "E0020",
                        format!("unknown attribute '#[{other}]'"),
                        sp,
                    ),
                }
            }
            self.expect(TokenKind::RBracket, "']'");
        }
        (no_mangle, repr)
    }

    fn parse_item(&mut self) {
        let (no_mangle, repr) = self.parse_attrs();
        let is_pub = self.eat(TokenKind::KwPub);
        match self.peek() {
            TokenKind::KwFn => {
                if let Some(decl) = self.parse_fn_decl(is_pub, false, no_mangle) {
                    self.ast.fns.push(decl);
                }
            }
            TokenKind::KwStruct => {
                if let Some(sd) = self.parse_struct_decl(is_pub, repr) {
                    self.ast.structs.push(sd);
                }
            }
            TokenKind::KwExtern => {
                let start = self.span();
                self.bump();
                let abi_ok = if self.peek() == TokenKind::StrLit {
                    let (_, idx, sp) = self.bump();
                    let raw = self.text(idx);
                    if raw == "\"C\"" {
                        true
                    } else {
                        self.diags.error(
                            "E0012",
                            format!("unsupported extern ABI {raw}; only \"C\" is supported"),
                            sp,
                        );
                        false
                    }
                } else {
                    self.diags
                        .error("E0012", "expected ABI string literal (\"C\") after extern", start);
                    false
                };
                if self.expect(TokenKind::LBrace, "'{'").is_none() {
                    self.sync_item();
                    return;
                }
                while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
                    let (fn_no_mangle, _) = self.parse_attrs();
                    let epub = self.eat(TokenKind::KwPub);
                    if self.peek() == TokenKind::KwFn {
                        if let Some(decl) = self.parse_fn_decl(epub, abi_ok, fn_no_mangle || true) {
                            self.ast.fns.push(decl);
                        } else {
                            self.sync_stmt();
                        }
                    } else {
                        self.diags.error(
                            "E0013",
                            format!("expected `fn` in extern block, found {:?}", self.peek()),
                            self.span(),
                        );
                        self.sync_stmt();
                    }
                }
                self.expect(TokenKind::RBrace, "'}'");
            }
            TokenKind::KwEnum
            | TokenKind::KwInterface
            | TokenKind::KwImpl
            | TokenKind::KwImport
            | TokenKind::KwConst
            | TokenKind::KwType => {
                let sp = self.span();
                self.diags.error(
                    "E0099",
                    format!("unsupported top-level construct {:?}", self.peek()),
                    sp,
                );
                self.bump();
                self.sync_item();
            }
            _ => {
                let sp = self.span();
                self.diags.error(
                    "E0013",
                    format!("expected top-level item, found {:?}", self.peek()),
                    sp,
                );
                self.sync_item();
            }
        }
    }

    fn parse_struct_decl(&mut self, is_pub: bool, repr: ReprKind) -> Option<StructDecl> {
        let (_, _, start) = self.bump(); // `struct`
        let (name_idx, _) = self.expect(TokenKind::Ident, "struct name")?;
        let name = self.interner.intern(self.text(name_idx));
        if self.peek() == TokenKind::LBracket {
            self.diags.error("E0099", "generic structs `[T]` not yet implemented", self.span());
            self.sync_item();
            return None;
        }
        self.expect(TokenKind::LBrace, "'{'")?;
        let mut fields = Vec::new();
        while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
            let f_pub = self.eat(TokenKind::KwPub);
            let f_sp = self.span();
            let Some((fn_idx, _)) = self.expect(TokenKind::Ident, "field name") else {
                self.sync_item();
                return None;
            };
            let fname = self.interner.intern(self.text(fn_idx));
            self.expect(TokenKind::Colon, "':'")?;
            let ty = self.parse_type()?;
            fields.push(FieldDecl {
                is_pub: f_pub,
                name: fname,
                ty,
                span: f_sp,
            });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::RBrace, "'}'")?;
        Some(StructDecl {
            is_pub,
            repr,
            name,
            fields,
            span: start,
        })
    }

    fn parse_fn_decl(&mut self, is_pub: bool, is_extern_c: bool, no_mangle: bool) -> Option<FnDecl> {
        let (_, _, start) = self.bump(); // `fn`
        if self.peek() == TokenKind::Dot {
            let sp = self.span();
            self.diags.error(
                "E0014",
                "v0.1 `fn.name` syntax was removed by ADR-007; use `fn name(...)`",
                sp,
            );
            self.bump();
        }
        let (name_idx, _) = self.expect(TokenKind::Ident, "function name")?;
        let name = self.interner.intern(self.text(name_idx));

        if self.peek() == TokenKind::LBracket {
            let sp = self.span();
            self.diags.error("E0099", "generic parameters `[T]` not yet implemented", sp);
            self.sync_item();
            return None;
        }

        self.expect(TokenKind::LParen, "'('")?;
        let mut params = Vec::new();
        while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
            let p_span = self.span();
            let mode = match self.peek() {
                TokenKind::KwLet => {
                    self.bump();
                    ParamPass::Let
                }
                TokenKind::KwInout => {
                    self.bump();
                    ParamPass::Inout
                }
                TokenKind::KwSink => {
                    self.bump();
                    ParamPass::Sink
                }
                _ => ParamPass::Let,
            };
            let (pname_idx, _) = self.expect(TokenKind::Ident, "parameter name")?;
            let pname = self.interner.intern(self.text(pname_idx));
            self.expect(TokenKind::Colon, "':'")?;
            let ty = self.parse_type()?;
            params.push(ParamAst {
                mode,
                name: pname,
                ty,
                span: p_span,
            });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::RParen, "')'")?;

        let ret = if self.eat(TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };

        let body = if is_extern_c {
            self.expect(TokenKind::Semicolon, "';'");
            None
        } else if self.peek() == TokenKind::LBrace {
            Some(self.parse_block()?)
        } else {
            let sp = self.span();
            self.diags.error(
                "E0015",
                "expected '{' to start function body (mandatory braces, ADR-007)",
                sp,
            );
            None
        };

        Some(FnDecl {
            is_pub,
            is_extern_c,
            no_mangle,
            name,
            params,
            ret,
            body,
            span: start,
        })
    }

    fn parse_type(&mut self) -> Option<TypeAstId> {
        let sp = self.span();
        if !self.enter_depth(sp) {
            return Some(self.ast.add_type(TypeAstKind::Error, sp));
        }
        let res = match self.peek() {
            TokenKind::Ident => {
                let (_, idx, sp) = self.bump();
                let sym = self.interner.intern(self.text(idx));
                if self.peek() == TokenKind::LBracket || self.peek() == TokenKind::ColonColon {
                    self.diags.error("E0099", "generic type arguments not yet implemented", self.span());
                }
                self.ast.add_type(TypeAstKind::Named(sym), sp)
            }
            TokenKind::LParen => {
                self.bump();
                if self.eat(TokenKind::RParen) {
                    self.ast.add_type(TypeAstKind::Unit, sp)
                } else {
                    self.diags.error("E0099", "tuple types not yet implemented", sp);
                    self.ast.add_type(TypeAstKind::Error, sp)
                }
            }
            TokenKind::Bang => {
                self.bump();
                self.ast.add_type(TypeAstKind::Never, sp)
            }
            TokenKind::Star => {
                self.bump();
                let mutable = if self.eat(TokenKind::KwMut) {
                    true
                } else if self.eat(TokenKind::KwConst) {
                    false
                } else {
                    self.diags.error("E0016", "expected 'const' or 'mut' after '*'", self.span());
                    false
                };
                let inner = self.parse_type()?;
                self.ast.add_type(TypeAstKind::RawPtr { mutable, inner }, sp)
            }
            _ => {
                self.diags
                    .error("E0017", format!("expected type, found {:?}", self.peek()), sp);
                self.ast.add_type(TypeAstKind::Error, sp)
            }
        };
        self.leave_depth();
        Some(res)
    }

    fn lookahead_is_place_assign(&self) -> bool {
        if self.peek() != TokenKind::Ident {
            return false;
        }
        let mut off = 1;
        while self.peek_at(off) == TokenKind::Dot && self.peek_at(off + 1) == TokenKind::Ident {
            off += 2;
        }
        is_assign_op(self.peek_at(off))
    }

    fn parse_block(&mut self) -> Option<BlockId> {
        let start = self.span();
        if !self.enter_depth(start) {
            return None;
        }
        if self.expect(TokenKind::LBrace, "'{' (mandatory braces, ADR-007)").is_none() {
            self.leave_depth();
            return None;
        }
        let mut stmts = Vec::new();
        let mut tail = None;

        while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
            let before = self.pos;
            match self.peek() {
                TokenKind::KwLet => {
                    if let Some(st) = self.parse_let() {
                        stmts.push(st);
                    } else {
                        self.sync_stmt();
                    }
                }
                TokenKind::KwReturn => {
                    let sp = self.span();
                    self.bump();
                    let val = if self.peek() == TokenKind::Semicolon {
                        None
                    } else {
                        Some(self.parse_expr(0, true))
                    };
                    self.expect(TokenKind::Semicolon, "';'");
                    stmts.push(self.ast.add_stmt(StmtKind::Return(val), sp));
                }
                TokenKind::KwBreak => {
                    let sp = self.span();
                    self.bump();
                    self.expect(TokenKind::Semicolon, "';'");
                    stmts.push(self.ast.add_stmt(StmtKind::Break, sp));
                }
                TokenKind::KwContinue => {
                    let sp = self.span();
                    self.bump();
                    self.expect(TokenKind::Semicolon, "';'");
                    stmts.push(self.ast.add_stmt(StmtKind::Continue, sp));
                }
                TokenKind::Ident if self.lookahead_is_place_assign() => {
                    let (_, name_idx, sp) = self.bump();
                    let target = self.interner.intern(self.text(name_idx));
                    let mut fields = Vec::new();
                    while self.eat(TokenKind::Dot) {
                        if let Some((f_idx, _)) = self.expect(TokenKind::Ident, "field name") {
                            fields.push(self.interner.intern(self.text(f_idx)));
                        } else {
                            break;
                        }
                    }
                    let (op_kind, _, _) = self.bump();
                    let op = tok_to_assign_op(op_kind);
                    let value = self.parse_expr(0, true);
                    self.expect(TokenKind::Semicolon, "';'");
                    stmts.push(self.ast.add_stmt(
                        StmtKind::Assign {
                            target,
                            fields,
                            op,
                            value,
                        },
                        sp,
                    ));
                }
                _ => {
                    let expr = self.parse_expr(0, true);
                    let expr_span = self.ast.exprs[expr.0 as usize].span;
                    let is_block_like = matches!(
                        self.ast.exprs[expr.0 as usize].kind,
                        ExprKind::If { .. }
                            | ExprKind::While { .. }
                            | ExprKind::Loop { .. }
                            | ExprKind::ForRange { .. }
                            | ExprKind::Unsafe { .. }
                            | ExprKind::Block(_)
                    );
                    if self.eat(TokenKind::Semicolon) {
                        stmts.push(self.ast.add_stmt(StmtKind::Expr(expr), expr_span));
                    } else if self.peek() == TokenKind::RBrace {
                        tail = Some(expr);
                    } else if is_block_like {
                        stmts.push(self.ast.add_stmt(StmtKind::Expr(expr), expr_span));
                    } else {
                        self.diags.error("E0018", "expected ';' or '}' after expression", self.span());
                        self.sync_stmt();
                    }
                }
            }
            if self.pos == before && !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
                self.bump();
            }
        }

        let end = self.span();
        self.expect(TokenKind::RBrace, "'}'");
        self.leave_depth();
        Some(self.ast.add_block(BlockAst {
            stmts,
            tail,
            span: Span::new(start.file, start.start, end.end),
        }))
    }

    fn parse_let(&mut self) -> Option<StmtId> {
        let (_, _, sp) = self.bump(); // `let`
        let mutable = self.eat(TokenKind::KwMut);
        let (name_idx, _) = self.expect(TokenKind::Ident, "variable name")?;
        let name = self.interner.intern(self.text(name_idx));
        let ty = if self.eat(TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(TokenKind::Eq, "'='")?;
        let init = self.parse_expr(0, true);
        self.expect(TokenKind::Semicolon, "';'")?;
        Some(self.ast.add_stmt(
            StmtKind::Let {
                mutable,
                name,
                ty,
                init,
            },
            sp,
        ))
    }

    fn parse_expr(&mut self, min_bp: u8, allow_struct_lit: bool) -> ExprId {
        let sp = self.span();
        if !self.enter_depth(sp) {
            return self.ast.add_expr(ExprKind::Error, sp);
        }
        let mut lhs = self.parse_prefix(allow_struct_lit);

        // Postfix field projections (`a.b.c`) bind tighter than unary/as/binary.
        while self.eat(TokenKind::Dot) {
            let fsp = self.span();
            if let Some((f_idx, _)) = self.expect(TokenKind::Ident, "field name") {
                let field = self.interner.intern(self.text(f_idx));
                lhs = self.ast.add_expr(ExprKind::Field { base: lhs, field }, fsp);
            } else {
                break;
            }
        }

        loop {
            if self.peek() == TokenKind::KwAs && 23 >= min_bp {
                let op_sp = self.span();
                self.bump();
                if let Some(ty) = self.parse_type() {
                    lhs = self.ast.add_expr(ExprKind::Cast { expr: lhs, ty }, op_sp);
                }
                continue;
            }

            let Some((op, l_bp, r_bp)) = infix_binding_power(self.peek()) else {
                break;
            };
            if l_bp < min_bp {
                break;
            }
            let op_sp = self.span();
            self.bump();
            let rhs = self.parse_expr(r_bp, allow_struct_lit);
            lhs = self.ast.add_expr(ExprKind::Binary { op, lhs, rhs }, op_sp);
        }

        self.leave_depth();
        lhs
    }

    fn parse_prefix(&mut self, allow_struct_lit: bool) -> ExprId {
        let sp = self.span();
        match self.peek() {
            TokenKind::IntLit => {
                let (_, idx, sp) = self.bump();
                let raw = self.text(idx);
                match decode_int_literal(raw) {
                    Ok((val, suf)) => {
                        let suf_sym = suf.map(|s| self.interner.intern(s));
                        self.ast.add_expr(ExprKind::IntLit(val, suf_sym), sp)
                    }
                    Err(msg) => {
                        self.diags.error("E0006", msg, sp);
                        self.ast.add_expr(ExprKind::Error, sp)
                    }
                }
            }
            TokenKind::FloatLit => {
                let (_, idx, sp) = self.bump();
                let raw = self.text(idx);
                let (num_str, suf) = if let Some(s) = raw.strip_suffix("f32") {
                    (s, Some("f32"))
                } else if let Some(s) = raw.strip_suffix("f64") {
                    (s, Some("f64"))
                } else {
                    (raw, None)
                };
                let cleaned = num_str.replace('_', "");
                match cleaned.parse::<f64>() {
                    Ok(v) => {
                        let suf_sym = suf.map(|s| self.interner.intern(s));
                        self.ast.add_expr(ExprKind::FloatLit(v, suf_sym), sp)
                    }
                    Err(_) => {
                        self.diags.error("E0007", format!("invalid float literal '{raw}'"), sp);
                        self.ast.add_expr(ExprKind::Error, sp)
                    }
                }
            }
            TokenKind::KwTrue => {
                self.bump();
                self.ast.add_expr(ExprKind::BoolLit(true), sp)
            }
            TokenKind::KwFalse => {
                self.bump();
                self.ast.add_expr(ExprKind::BoolLit(false), sp)
            }
            TokenKind::StrLit => {
                let (_, idx, sp) = self.bump();
                let sym = self.interner.intern(self.text(idx));
                self.ast.add_expr(ExprKind::StrLit(sym), sp)
            }
            TokenKind::Minus => {
                self.bump();
                let expr = self.parse_expr(21, allow_struct_lit);
                self.ast.add_expr(
                    ExprKind::Unary {
                        op: UnaryOp::Neg,
                        expr,
                    },
                    sp,
                )
            }
            TokenKind::Bang => {
                self.bump();
                let expr = self.parse_expr(21, allow_struct_lit);
                self.ast.add_expr(
                    ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr,
                    },
                    sp,
                )
            }
            TokenKind::KwMove => {
                self.bump();
                let expr = self.parse_expr(21, allow_struct_lit);
                self.ast.add_expr(
                    ExprKind::Unary {
                        op: UnaryOp::Move,
                        expr,
                    },
                    sp,
                )
            }
            TokenKind::Ident => {
                let (_, idx, sp) = self.bump();
                let sym = self.interner.intern(self.text(idx));
                if self.peek() == TokenKind::ColonColon {
                    self.diags.error("E0099", "explicit generic args `::[T]` not yet implemented", self.span());
                }
                if self.eat(TokenKind::LParen) {
                    let mut args = Vec::new();
                    while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
                        let a_sp = self.span();
                        let mode = if self.eat(TokenKind::KwInout) {
                            CallArgMode::Inout
                        } else if self.eat(TokenKind::KwMove) {
                            CallArgMode::Move
                        } else {
                            CallArgMode::Let
                        };
                        let expr = self.parse_expr(0, true);
                        args.push(CallArg {
                            mode,
                            expr,
                            span: a_sp,
                        });
                        if !self.eat(TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(TokenKind::RParen, "')'");
                    self.ast.add_expr(ExprKind::Call { callee: sym, args }, sp)
                } else if allow_struct_lit && self.eat(TokenKind::LBrace) {
                    let mut fields = Vec::new();
                    while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
                        let fsp = self.span();
                        let Some((f_idx, _)) = self.expect(TokenKind::Ident, "field name") else {
                            break;
                        };
                        let fname = self.interner.intern(self.text(f_idx));
                        if self.expect(TokenKind::Colon, "':'").is_none() {
                            break;
                        }
                        let expr = self.parse_expr(0, true);
                        fields.push(FieldInit {
                            name: fname,
                            expr,
                            span: fsp,
                        });
                        if !self.eat(TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(TokenKind::RBrace, "'}'");
                    self.ast.add_expr(ExprKind::StructLit { name: sym, fields }, sp)
                } else {
                    self.ast.add_expr(ExprKind::Ident(sym), sp)
                }
            }
            TokenKind::LParen => {
                self.bump();
                if self.eat(TokenKind::RParen) {
                    self.ast.add_expr(ExprKind::UnitLit, sp)
                } else {
                    let inner = self.parse_expr(0, true);
                    self.expect(TokenKind::RParen, "')'");
                    inner
                }
            }
            TokenKind::KwIf => self.parse_if_expr(),
            TokenKind::KwWhile => {
                self.bump();
                let cond = self.parse_expr(0, false);
                let Some(body) = self.parse_block() else {
                    return self.ast.add_expr(ExprKind::Error, sp);
                };
                self.ast.add_expr(ExprKind::While { cond, body }, sp)
            }
            TokenKind::KwLoop => {
                self.bump();
                let Some(body) = self.parse_block() else {
                    return self.ast.add_expr(ExprKind::Error, sp);
                };
                self.ast.add_expr(ExprKind::Loop { body }, sp)
            }
            TokenKind::KwFor => {
                self.bump();
                let Some((var_idx, _)) = self.expect(TokenKind::Ident, "loop variable") else {
                    return self.ast.add_expr(ExprKind::Error, sp);
                };
                let var = self.interner.intern(self.text(var_idx));
                self.expect(TokenKind::KwIn, "'in'");
                let start = self.parse_expr(0, false);
                let inclusive = if self.eat(TokenKind::DotDotEq) {
                    true
                } else {
                    self.expect(TokenKind::DotDot, "'..' or '..='");
                    false
                };
                let end = self.parse_expr(0, false);
                let Some(body) = self.parse_block() else {
                    return self.ast.add_expr(ExprKind::Error, sp);
                };
                self.ast.add_expr(
                    ExprKind::ForRange {
                        var,
                        start,
                        end,
                        inclusive,
                        body,
                    },
                    sp,
                )
            }
            TokenKind::KwUnsafe => {
                self.bump();
                let Some(body) = self.parse_block() else {
                    return self.ast.add_expr(ExprKind::Error, sp);
                };
                self.ast.add_expr(ExprKind::Unsafe { body }, sp)
            }
            TokenKind::LBrace => {
                if let Some(b) = self.parse_block() {
                    self.ast.add_expr(ExprKind::Block(b), sp)
                } else {
                    self.ast.add_expr(ExprKind::Error, sp)
                }
            }
            other => {
                self.diags
                    .error("E0019", format!("expected expression, found {other:?}"), sp);
                if other != TokenKind::Eof {
                    self.bump();
                }
                self.ast.add_expr(ExprKind::Error, sp)
            }
        }
    }

    fn parse_if_expr(&mut self) -> ExprId {
        let sp = self.span();
        self.bump(); // `if` or `elif`
        let cond = self.parse_expr(0, false);
        let Some(then_block) = self.parse_block() else {
            return self.ast.add_expr(ExprKind::Error, sp);
        };
        let else_block = if self.peek() == TokenKind::KwElif {
            let elif_sp = self.span();
            let elif_expr = self.parse_if_expr();
            Some(self.ast.add_block(BlockAst {
                stmts: Vec::new(),
                tail: Some(elif_expr),
                span: elif_sp,
            }))
        } else if self.eat(TokenKind::KwElse) {
            self.parse_block()
        } else {
            None
        };
        self.ast.add_expr(
            ExprKind::If {
                cond,
                then_block,
                else_block,
            },
            sp,
        )
    }
}

fn is_assign_op(k: TokenKind) -> bool {
    matches!(
        k,
        TokenKind::Eq
            | TokenKind::PlusEq
            | TokenKind::MinusEq
            | TokenKind::StarEq
            | TokenKind::SlashEq
            | TokenKind::PercentEq
            | TokenKind::AmpEq
            | TokenKind::PipeEq
            | TokenKind::CaretEq
            | TokenKind::LtLtEq
            | TokenKind::GtGtEq
    )
}

fn tok_to_assign_op(k: TokenKind) -> AssignOp {
    match k {
        TokenKind::Eq => AssignOp::Assign,
        TokenKind::PlusEq => AssignOp::Add,
        TokenKind::MinusEq => AssignOp::Sub,
        TokenKind::StarEq => AssignOp::Mul,
        TokenKind::SlashEq => AssignOp::Div,
        TokenKind::PercentEq => AssignOp::Rem,
        TokenKind::AmpEq => AssignOp::BitAnd,
        TokenKind::PipeEq => AssignOp::BitOr,
        TokenKind::CaretEq => AssignOp::BitXor,
        TokenKind::LtLtEq => AssignOp::Shl,
        TokenKind::GtGtEq => AssignOp::Shr,
        _ => AssignOp::Assign,
    }
}

fn infix_binding_power(k: TokenKind) -> Option<(BinOp, u8, u8)> {
    Some(match k {
        TokenKind::PipePipe => (BinOp::Or, 1, 2),
        TokenKind::AmpAmp => (BinOp::And, 3, 4),
        TokenKind::EqEq => (BinOp::Eq, 5, 6),
        TokenKind::BangEq => (BinOp::Ne, 5, 6),
        TokenKind::Lt => (BinOp::Lt, 5, 6),
        TokenKind::LtEq => (BinOp::Le, 5, 6),
        TokenKind::Gt => (BinOp::Gt, 5, 6),
        TokenKind::GtEq => (BinOp::Ge, 5, 6),
        TokenKind::Pipe => (BinOp::BitOr, 7, 8),
        TokenKind::Caret => (BinOp::BitXor, 9, 10),
        TokenKind::Amp => (BinOp::BitAnd, 11, 12),
        TokenKind::LtLt => (BinOp::Shl, 13, 14),
        TokenKind::GtGt => (BinOp::Shr, 13, 14),
        TokenKind::Plus => (BinOp::Add, 15, 16),
        TokenKind::Minus => (BinOp::Sub, 15, 16),
        TokenKind::Star => (BinOp::Mul, 17, 18),
        TokenKind::Slash => (BinOp::Div, 17, 18),
        TokenKind::Percent => (BinOp::Rem, 17, 18),
        _ => return None,
    })
}
