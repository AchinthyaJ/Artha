//! Hand-written LL(1) recursive-descent + Pratt parser for Python-style
//! indentation syntax (`ADR-016`, superseding `ADR-007`).
//!
//! Enforces `MAX_PARSE_DEPTH` on all recursive entry points (Correction 6).

use crate::ast::*;
use crate::lexer::{decode_int_literal, TokenKind, TokenStream};
use crate::{DiagSink, Interner, Span, Symbol, MAX_PARSE_DEPTH};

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
        current_impl_target: None,
        current_impl_args: Vec::new(),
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
    current_impl_target: Option<Symbol>,
    current_impl_args: Vec<TypeAstId>,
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

    fn skip_newlines(&mut self) {
        while self.eat(TokenKind::Newline) {}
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
                | TokenKind::KwEnum
                | TokenKind::KwPub
                | TokenKind::KwExtern
        ) {
            self.bump();
        }
    }

    fn sync_line(&mut self) {
        while !matches!(self.peek(), TokenKind::Newline | TokenKind::Dedent | TokenKind::Eof) {
            self.bump();
        }
        self.eat(TokenKind::Newline);
    }

    fn parse_program(&mut self) {
        self.skip_newlines();
        while self.peek() != TokenKind::Eof {
            let before = self.pos;
            self.parse_item();
            self.skip_newlines();
            if self.pos == before && self.peek() != TokenKind::Eof {
                self.bump();
            }
        }
    }

    fn parse_attrs(&mut self) -> (bool, ReprKind) {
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
                    other => self.diags.error("E0020", format!("unknown attribute '#[{other}]'"), sp),
                }
            }
            self.expect(TokenKind::RBracket, "']'");
            self.skip_newlines();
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
            TokenKind::KwEnum => {
                if let Some(ed) = self.parse_enum_decl(is_pub) {
                    self.ast.enums.push(ed);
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
                        self.diags.error("E0012", format!("unsupported extern ABI {raw}; only \"C\""), sp);
                        false
                    }
                } else {
                    self.diags.error("E0012", "expected ABI string literal (\"C\") after extern", start);
                    false
                };
                if self.expect(TokenKind::Colon, "':' (ADR-016)").is_none() {
                    self.sync_item();
                    return;
                }
                self.expect(TokenKind::Newline, "newline");
                if self.expect(TokenKind::Indent, "indented block").is_none() {
                    self.sync_item();
                    return;
                }
                while !matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
                    self.skip_newlines();
                    if matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
                        break;
                    }
                    let _ = self.parse_attrs();
                    let epub = self.eat(TokenKind::KwPub);
                    if self.peek() == TokenKind::KwFn {
                        if let Some(decl) = self.parse_fn_decl(epub, abi_ok, true) {
                            self.ast.fns.push(decl);
                        } else {
                            self.sync_line();
                        }
                    } else {
                        self.diags.error(
                            "E0013",
                            format!("expected `fn` in extern block, found {:?}", self.peek()),
                            self.span(),
                        );
                        self.sync_line();
                    }
                    self.skip_newlines();
                }
                self.expect(TokenKind::Dedent, "dedent");
            }
            TokenKind::KwImpl => {
                if let Some(decl) = self.parse_impl_decl() {
                    self.ast.impls.push(decl);
                } else {
                    self.sync_item();
                }
            }
            TokenKind::KwImport => {
                let (_, _, sp) = self.bump();
                let mut path = Vec::new();
                if let Some((idx, _)) = self.expect(TokenKind::Ident, "module path") {
                    path.push(self.interner.intern(self.text(idx)));
                    while self.eat(TokenKind::Dot) {
                        if let Some((sidx, _)) = self.expect(TokenKind::Ident, "module segment") {
                            path.push(self.interner.intern(self.text(sidx)));
                        } else {
                            break;
                        }
                    }
                    self.ast.imports.push(ImportDecl { path, span: sp });
                }
                self.expect_end_of_line();
            }
            TokenKind::KwInterface
            | TokenKind::KwConst
            | TokenKind::KwType => {
                let sp = self.span();
                self.diags.error("E0099", format!("unsupported top-level construct {:?}", self.peek()), sp);
                self.bump();
                self.sync_item();
            }
            _ => {
                let sp = self.span();
                self.diags.error("E0013", format!("expected top-level item, found {:?}", self.peek()), sp);
                self.sync_item();
            }
        }
    }

    fn parse_type_params(&mut self) -> Vec<Symbol> {
        let mut params = Vec::new();
        if !self.eat(TokenKind::LBracket) {
            return params;
        }
        while !matches!(self.peek(), TokenKind::RBracket | TokenKind::Eof) {
            let Some((p_idx, _)) = self.expect(TokenKind::Ident, "generic type parameter") else {
                break;
            };
            params.push(self.interner.intern(self.text(p_idx)));
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::RBracket, "']'");
        params
    }

    fn parse_turbo_type_args(&mut self) -> Vec<TypeAstId> {
        let mut args = Vec::new();
        if !self.eat(TokenKind::ColonColon) {
            return args;
        }
        if self.expect(TokenKind::LBracket, "'[' after '::'").is_none() {
            return args;
        }
        while !matches!(self.peek(), TokenKind::RBracket | TokenKind::Eof) {
            if let Some(tid) = self.parse_type() {
                args.push(tid);
            } else {
                break;
            }
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::RBracket, "']'");
        args
    }

    fn clone_self_type_args(&mut self) -> Vec<TypeAstId> {
        self.current_impl_args.clone()
    }

    fn parse_impl_decl(&mut self) -> Option<ImplDecl> {
        let (_, _, start) = self.bump(); // `impl`
        let type_params = self.parse_type_params();
        let (name_idx, _) = self.expect(TokenKind::Ident, "type name for `impl`")?;
        let target = self.interner.intern(self.text(name_idx));
        let mut target_args = Vec::new();
        if self.eat(TokenKind::LBracket) {
            while !matches!(self.peek(), TokenKind::RBracket | TokenKind::Eof) {
                target_args.push(self.parse_type()?);
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.expect(TokenKind::RBracket, "']'");
        }
        self.expect(TokenKind::Colon, "':' (ADR-016)")?;
        self.expect(TokenKind::Newline, "newline")?;
        self.expect(TokenKind::Indent, "indented impl body")?;
        let prev_target = self.current_impl_target.replace(target);
        let prev_args = std::mem::replace(&mut self.current_impl_args, target_args.clone());
        let mut methods = Vec::new();
        while !matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
            self.skip_newlines();
            if matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
                break;
            }
            let _ = self.parse_attrs();
            let mpub = self.eat(TokenKind::KwPub);
            if self.peek() == TokenKind::KwFn {
                if let Some(decl) = self.parse_fn_decl(mpub, false, false) {
                    methods.push(decl);
                } else {
                    self.sync_line();
                }
            } else {
                self.diags.error(
                    "E0013",
                    format!("expected `fn` in `impl` block, found {:?}", self.peek()),
                    self.span(),
                );
                self.sync_line();
            }
            self.skip_newlines();
        }
        self.expect(TokenKind::Dedent, "dedent");
        self.current_impl_target = prev_target;
        self.current_impl_args = prev_args;
        Some(ImplDecl {
            type_params,
            target,
            target_args,
            methods,
            span: start,
        })
    }

    fn parse_enum_decl(&mut self, is_pub: bool) -> Option<EnumDecl> {
        let (_, _, start) = self.bump(); // `enum`
        let (name_idx, _) = self.expect(TokenKind::Ident, "enum name")?;
        let name = self.interner.intern(self.text(name_idx));
        let type_params = self.parse_type_params();
        self.expect(TokenKind::Colon, "':' (ADR-016)")?;
        self.expect(TokenKind::Newline, "newline")?;
        self.expect(TokenKind::Indent, "indented enum body")?;
        let mut variants = Vec::new();
        while !matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
            self.skip_newlines();
            if matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
                break;
            }
            let v_sp = self.span();
            let Some((vn_idx, _)) = self.expect(TokenKind::Ident, "variant name") else {
                self.sync_line();
                continue;
            };
            let vname = self.interner.intern(self.text(vn_idx));
            let mut fields = Vec::new();
            if self.eat(TokenKind::LParen) {
                while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
                    fields.push(self.parse_type()?);
                    if !self.eat(TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(TokenKind::RParen, "')'");
            }
            variants.push(VariantDecl { name: vname, fields, span: v_sp });
            self.eat(TokenKind::Comma);
            self.expect(TokenKind::Newline, "newline");
        }
        self.expect(TokenKind::Dedent, "dedent");
        Some(EnumDecl { is_pub, name, type_params, variants, span: start })
    }

    fn parse_struct_decl(&mut self, is_pub: bool, repr: ReprKind) -> Option<StructDecl> {
        let (_, _, start) = self.bump(); // `struct`
        let (name_idx, _) = self.expect(TokenKind::Ident, "struct name")?;
        let name = self.interner.intern(self.text(name_idx));
        let type_params = self.parse_type_params();
        self.expect(TokenKind::Colon, "':' (ADR-016)")?;
        self.expect(TokenKind::Newline, "newline")?;
        self.expect(TokenKind::Indent, "indented struct body")?;
        let mut fields = Vec::new();
        while !matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
            self.skip_newlines();
            if matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
                break;
            }
            let f_pub = self.eat(TokenKind::KwPub);
            let f_sp = self.span();
            let Some((fn_idx, _)) = self.expect(TokenKind::Ident, "field name") else {
                self.sync_line();
                continue;
            };
            let fname = self.interner.intern(self.text(fn_idx));
            if self.expect(TokenKind::Colon, "':'").is_none() {
                self.sync_line();
                continue;
            }
            let ty = self.parse_type()?;
            fields.push(FieldDecl {
                is_pub: f_pub,
                name: fname,
                ty,
                span: f_sp,
            });
            self.eat(TokenKind::Comma);
            self.expect(TokenKind::Newline, "newline");
        }
        self.expect(TokenKind::Dedent, "dedent");
        Some(StructDecl {
            is_pub,
            repr,
            name,
            type_params,
            fields,
            span: start,
        })
    }

    fn parse_fn_decl(&mut self, is_pub: bool, is_extern_c: bool, no_mangle: bool) -> Option<FnDecl> {
        let (_, _, start) = self.bump(); // `fn`
        if self.peek() == TokenKind::Dot {
            self.diags.error(
                "E0014",
                "v0.1 `fn.name` syntax was removed by ADR-016; use `fn name(...):`",
                self.span(),
            );
            self.bump();
        }
        let (name_idx, _) = self.expect(TokenKind::Ident, "function name")?;
        let name = self.interner.intern(self.text(name_idx));
        let type_params = self.parse_type_params();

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
            let (pname, ty) = if self.peek() == TokenKind::KwSelfLower {
                let (_, _, ssp) = self.bump();
                let ssym = self.interner.intern("self");
                let sty = if self.eat(TokenKind::Colon) {
                    self.parse_type()?
                } else if let Some(target) = self.current_impl_target {
                    let args = self.clone_self_type_args();
                    if args.is_empty() {
                        self.ast.add_type(TypeAstKind::Named(target), ssp)
                    } else {
                        self.ast.add_type(TypeAstKind::GenericApp { name: target, args }, ssp)
                    }
                } else {
                    self.diags.error("E0013", "`self` parameter only valid inside `impl` block", ssp);
                    self.ast.add_type(TypeAstKind::Error, ssp)
                };
                (ssym, sty)
            } else {
                let (pname_idx, _) = self.expect(TokenKind::Ident, "parameter name")?;
                let pname = self.interner.intern(self.text(pname_idx));
                self.expect(TokenKind::Colon, "':'")?;
                let ty = self.parse_type()?;
                (pname, ty)
            };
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
            self.eat(TokenKind::Semicolon);
            self.expect(TokenKind::Newline, "newline");
            None
        } else {
            if self.peek() == TokenKind::LBrace {
                self.diags.error(
                    "E0015",
                    "braces `{}` were replaced by `:` + indentation (ADR-016)",
                    self.span(),
                );
            }
            Some(self.parse_indented_block()?)
        };

        Some(FnDecl {
            is_pub,
            is_extern_c,
            no_mangle,
            name,
            type_params,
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
            TokenKind::KwSelfUpper => {
                let (_, _, sp) = self.bump();
                if let Some(target) = self.current_impl_target {
                    let args = self.clone_self_type_args();
                    if args.is_empty() {
                        self.ast.add_type(TypeAstKind::Named(target), sp)
                    } else {
                        self.ast.add_type(TypeAstKind::GenericApp { name: target, args }, sp)
                    }
                } else {
                    self.diags.error("E0013", "`Self` only valid inside `impl` block", sp);
                    self.ast.add_type(TypeAstKind::Error, sp)
                }
            }
            TokenKind::Ident => {
                let (_, idx, sp) = self.bump();
                let name = self.text(idx);
                if (name == "Slice" || name == "MutSlice") && self.eat(TokenKind::LBracket) {
                    let elem = self.parse_type()?;
                    self.expect(TokenKind::RBracket, "']'");
                    return Some(self.ast.add_type(
                        TypeAstKind::Slice {
                            elem,
                            mutable: name == "MutSlice",
                        },
                        sp,
                    ));
                }
                let sym = self.interner.intern(name);
                if self.eat(TokenKind::LBracket) {
                    let mut args = Vec::new();
                    while !matches!(self.peek(), TokenKind::RBracket | TokenKind::Eof) {
                        args.push(self.parse_type()?);
                        if !self.eat(TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(TokenKind::RBracket, "']'");
                    self.ast.add_type(TypeAstKind::GenericApp { name: sym, args }, sp)
                } else {
                    self.ast.add_type(TypeAstKind::Named(sym), sp)
                }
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
            TokenKind::LBracket => {
                self.bump();
                let elem = self.parse_type()?;
                self.expect(TokenKind::Semicolon, "';' in fixed array type `[T; N]`")?;
                let len = if let Some((idx, l_sp)) = self.expect(TokenKind::IntLit, "array length") {
                    match decode_int_literal(self.text(idx)) {
                        Ok((v, None)) => v as u64,
                        _ => {
                            self.diags.error("E0006", "array length must be an unsuffixed integer literal", l_sp);
                            0
                        }
                    }
                } else {
                    0
                };
                self.expect(TokenKind::RBracket, "']'");
                self.ast.add_type(TypeAstKind::Array { elem, len }, sp)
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
                self.diags.error("E0017", format!("expected type, found {:?}", self.peek()), sp);
                self.ast.add_type(TypeAstKind::Error, sp)
            }
        };
        self.leave_depth();
        Some(res)
    }

    fn lookahead_is_place_assign(&self) -> bool {
        if !matches!(self.peek(), TokenKind::Ident | TokenKind::KwSelfLower) {
            return false;
        }
        let mut off = 1;
        // `x: Type = expr`
        if self.peek_at(1) == TokenKind::Colon {
            return true;
        }
        // `x[...]`
        if self.peek_at(1) == TokenKind::LBracket {
            let mut depth = 1usize;
            off = 2;
            while depth > 0 {
                match self.peek_at(off) {
                    TokenKind::LBracket => depth += 1,
                    TokenKind::RBracket => depth -= 1,
                    TokenKind::Eof | TokenKind::Newline => return false,
                    _ => {}
                }
                off += 1;
            }
            return is_assign_op(self.peek_at(off));
        }
        while self.peek_at(off) == TokenKind::Dot && self.peek_at(off + 1) == TokenKind::Ident {
            off += 2;
        }
        if self.peek_at(off) == TokenKind::LBracket {
            let mut depth = 1usize;
            off += 1;
            while depth > 0 {
                match self.peek_at(off) {
                    TokenKind::LBracket => depth += 1,
                    TokenKind::RBracket => depth -= 1,
                    TokenKind::Eof | TokenKind::Newline => return false,
                    _ => {}
                }
                off += 1;
            }
        }
        is_assign_op(self.peek_at(off))
    }

    fn parse_indented_block(&mut self) -> Option<BlockId> {
        let start = self.span();
        if !self.enter_depth(start) {
            return None;
        }
        if self.expect(TokenKind::Colon, "':' (ADR-016)").is_none() {
            self.leave_depth();
            return None;
        }
        if self.expect(TokenKind::Newline, "newline after ':'").is_none() {
            self.leave_depth();
            return None;
        }
        if self.expect(TokenKind::Indent, "indented block").is_none() {
            self.leave_depth();
            return None;
        }

        let mut stmts = Vec::new();
        while !matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
            self.skip_newlines();
            if matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
                break;
            }
            let before = self.pos;
            match self.peek() {
                TokenKind::KwConst => {
                    if let Some(st) = self.parse_const() {
                        stmts.push(st);
                    } else {
                        self.sync_line();
                    }
                }
                TokenKind::KwReturn => {
                    let sp = self.span();
                    self.bump();
                    let val = if matches!(self.peek(), TokenKind::Newline | TokenKind::Dedent | TokenKind::Eof) {
                        None
                    } else {
                        Some(self.parse_expr(0))
                    };
                    self.expect_end_of_line();
                    stmts.push(self.ast.add_stmt(StmtKind::Return(val), sp));
                }
                TokenKind::KwBreak => {
                    let sp = self.span();
                    self.bump();
                    self.expect_end_of_line();
                    stmts.push(self.ast.add_stmt(StmtKind::Break, sp));
                }
                TokenKind::KwContinue => {
                    let sp = self.span();
                    self.bump();
                    self.expect_end_of_line();
                    stmts.push(self.ast.add_stmt(StmtKind::Continue, sp));
                }
                TokenKind::Ident | TokenKind::KwSelfLower if self.lookahead_is_place_assign() => {
                    let (tk, name_idx, sp) = self.bump();
                    let target = if tk == TokenKind::KwSelfLower {
                        self.interner.intern("self")
                    } else {
                        self.interner.intern(self.text(name_idx))
                    };
                    let mut fields = Vec::new();
                    let mut ty = None;
                    if self.eat(TokenKind::Colon) {
                        ty = self.parse_type();
                        self.expect(TokenKind::Eq, "'='");
                        let value = self.parse_expr(0);
                        self.expect_end_of_line();
                        stmts.push(self.ast.add_stmt(
                            StmtKind::Assign {
                                target,
                                ty,
                                fields,
                                index: None,
                                op: AssignOp::Assign,
                                value,
                            },
                            sp,
                        ));
                    } else if self.eat(TokenKind::LBracket) {
                        let idx_expr = self.parse_expr(0);
                        self.expect(TokenKind::RBracket, "']'");
                        let (op_kind, _, _) = self.bump();
                        let op = tok_to_assign_op(op_kind);
                        let value = self.parse_expr(0);
                        self.expect_end_of_line();
                        stmts.push(self.ast.add_stmt(
                            StmtKind::Assign {
                                target,
                                ty: None,
                                fields,
                                index: Some(idx_expr),
                                op,
                                value,
                            },
                            sp,
                        ));
                    } else {
                        while self.eat(TokenKind::Dot) {
                            if let Some((f_idx, _)) = self.expect(TokenKind::Ident, "field name") {
                                fields.push(self.interner.intern(self.text(f_idx)));
                            } else {
                                break;
                            }
                        }
                        let index = if self.eat(TokenKind::LBracket) {
                            let idx_expr = self.parse_expr(0);
                            self.expect(TokenKind::RBracket, "']'");
                            Some(idx_expr)
                        } else {
                            None
                        };
                        let (op_kind, _, _) = self.bump();
                        let op = tok_to_assign_op(op_kind);
                        let value = self.parse_expr(0);
                        self.expect_end_of_line();
                        stmts.push(self.ast.add_stmt(
                            StmtKind::Assign {
                                target,
                                ty,
                                fields,
                                index,
                                op,
                                value,
                            },
                            sp,
                        ));
                    }
                }
                TokenKind::KwIf => {
                    let sp = self.span();
                    let e = self.parse_if_stmt();
                    stmts.push(self.ast.add_stmt(StmtKind::Expr(e), sp));
                }
                TokenKind::KwMatch => {
                    let sp = self.span();
                    let e = self.parse_match_stmt();
                    stmts.push(self.ast.add_stmt(StmtKind::Expr(e), sp));
                }
                TokenKind::KwWhile => {
                    let sp = self.span();
                    self.bump();
                    let cond = self.parse_expr(0);
                    let body = self.parse_indented_block()?;
                    let e = self.ast.add_expr(ExprKind::While { cond, body }, sp);
                    stmts.push(self.ast.add_stmt(StmtKind::Expr(e), sp));
                }
                TokenKind::KwLoop => {
                    let sp = self.span();
                    self.bump();
                    let body = self.parse_indented_block()?;
                    let e = self.ast.add_expr(ExprKind::Loop { body }, sp);
                    stmts.push(self.ast.add_stmt(StmtKind::Expr(e), sp));
                }
                TokenKind::KwFor => {
                    let sp = self.span();
                    self.bump();
                    let (var_idx, _) = self.expect(TokenKind::Ident, "loop variable")?;
                    let var = self.interner.intern(self.text(var_idx));
                    self.expect(TokenKind::KwIn, "'in'");
                    let start = self.parse_expr(0);
                    let inclusive = if self.eat(TokenKind::DotDotEq) {
                        true
                    } else {
                        self.expect(TokenKind::DotDot, "'..' or '..='");
                        false
                    };
                    let end = self.parse_expr(0);
                    let body = self.parse_indented_block()?;
                    let e = self.ast.add_expr(
                        ExprKind::ForRange {
                            var,
                            start,
                            end,
                            inclusive,
                            body,
                        },
                        sp,
                    );
                    stmts.push(self.ast.add_stmt(StmtKind::Expr(e), sp));
                }
                TokenKind::KwUnsafe => {
                    let sp = self.span();
                    self.bump();
                    let body = self.parse_indented_block()?;
                    let e = self.ast.add_expr(ExprKind::Unsafe { body }, sp);
                    stmts.push(self.ast.add_stmt(StmtKind::Expr(e), sp));
                }
                _ => {
                    let expr = self.parse_expr(0);
                    let esp = self.ast.exprs[expr.0 as usize].span;
                    if is_assign_op(self.peek()) {
                        if let ExprKind::Unary { op: UnaryOp::Deref, expr: ptr } = self.ast.exprs[expr.0 as usize].kind {
                            let (op_kind, _, _) = self.bump();
                            let op = tok_to_assign_op(op_kind);
                            let value = self.parse_expr(0);
                            self.expect_end_of_line();
                            stmts.push(self.ast.add_stmt(StmtKind::DerefAssign { ptr, op, value }, esp));
                            continue;
                        }
                    }
                    self.expect_end_of_line();
                    stmts.push(self.ast.add_stmt(StmtKind::Expr(expr), esp));
                }
            }
            if self.pos == before && !matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
                self.bump();
            }
        }

        let end = self.span();
        self.expect(TokenKind::Dedent, "dedent");
        self.leave_depth();
        Some(self.ast.add_block(BlockAst {
            stmts,
            tail: None,
            span: Span::new(start.file, start.start, end.end),
        }))
    }

    fn expect_end_of_line(&mut self) {
        if matches!(self.peek(), TokenKind::Newline) {
            self.bump();
        } else if matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
            // implicit newline before dedent/eof
        } else {
            self.diags.error(
                "E0018",
                format!("expected newline, found {:?}", self.peek()),
                self.span(),
            );
            self.sync_line();
        }
    }

    fn parse_const(&mut self) -> Option<StmtId> {
        let (_, _, sp) = self.bump(); // `const`
        let (name_idx, _) = self.expect(TokenKind::Ident, "constant name")?;
        let name = self.interner.intern(self.text(name_idx));
        let ty = if self.eat(TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(TokenKind::Eq, "'='")?;
        let init = self.parse_expr(0);
        self.expect_end_of_line();
        Some(self.ast.add_stmt(StmtKind::Const { name, ty, init }, sp))
    }

    fn parse_expr(&mut self, min_bp: u8) -> ExprId {
        let sp = self.span();
        if !self.enter_depth(sp) {
            return self.ast.add_expr(ExprKind::Error, sp);
        }
        let mut lhs = self.parse_prefix();

        loop {
            if self.eat(TokenKind::Dot) {
                let fsp = self.span();
                if let Some((f_idx, _)) = self.expect(TokenKind::Ident, "field or method name") {
                    let sym = self.interner.intern(self.text(f_idx));
                    if self.eat(TokenKind::LParen) {
                        let mut args = Vec::new();
                        while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
                            let a_sp = self.span();
                            let is_move = self.eat(TokenKind::KwMove);
                            let expr = self.parse_expr(0);
                            args.push(CallArg { is_move, expr, span: a_sp });
                            if !self.eat(TokenKind::Comma) {
                                break;
                            }
                        }
                        self.expect(TokenKind::RParen, "')'");
                        lhs = self.ast.add_expr(
                            ExprKind::MethodCall {
                                receiver: lhs,
                                method: sym,
                                args,
                            },
                            fsp,
                        );
                    } else {
                        lhs = self.ast.add_expr(ExprKind::Field { base: lhs, field: sym }, fsp);
                    }
                } else {
                    break;
                }
            } else if self.eat(TokenKind::LBracket) {
                let isp = self.span();
                let index = self.parse_expr(0);
                self.expect(TokenKind::RBracket, "']'");
                lhs = self.ast.add_expr(ExprKind::Index { base: lhs, index }, isp);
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
            let rhs = self.parse_expr(r_bp);
            lhs = self.ast.add_expr(ExprKind::Binary { op, lhs, rhs }, op_sp);
        }

        self.leave_depth();
        lhs
    }

    fn parse_prefix(&mut self) -> ExprId {
        let sp = self.span();
        match self.peek() {
            TokenKind::IntLit => {
                let (_, idx, sp) = self.bump();
                match decode_int_literal(self.text(idx)) {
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
                match num_str.replace('_', "").parse::<f64>() {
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
                let expr = self.parse_expr(21);
                self.ast.add_expr(ExprKind::Unary { op: UnaryOp::Neg, expr }, sp)
            }
            TokenKind::Bang | TokenKind::KwNot => {
                self.bump();
                let expr = self.parse_expr(21);
                self.ast.add_expr(ExprKind::Unary { op: UnaryOp::Not, expr }, sp)
            }
            TokenKind::KwMove => {
                self.bump();
                let expr = self.parse_expr(21);
                self.ast.add_expr(ExprKind::Unary { op: UnaryOp::Move, expr }, sp)
            }
            TokenKind::Star => {
                self.bump();
                let expr = self.parse_expr(21);
                self.ast.add_expr(ExprKind::Unary { op: UnaryOp::Deref, expr }, sp)
            }
            TokenKind::KwSelfLower => {
                let (_, _, sp) = self.bump();
                let sym = self.interner.intern("self");
                self.ast.add_expr(ExprKind::Ident(sym), sp)
            }
            TokenKind::KwSelfUpper | TokenKind::Ident => {
                let (tk, idx, sp) = self.bump();
                let (sym, type_args) = if tk == TokenKind::KwSelfUpper {
                    if let Some(target) = self.current_impl_target {
                        (target, self.clone_self_type_args())
                    } else {
                        self.diags.error("E0013", "`Self` only valid inside `impl` block", sp);
                        (self.interner.intern("Self"), Vec::new())
                    }
                } else {
                    let s = self.interner.intern(self.text(idx));
                    let ta = self.parse_turbo_type_args();
                    (s, ta)
                };
                if self.eat(TokenKind::LParen) {
                    // ADR-016: `Point(x: 1, y: 2)` is a struct literal when first item is `Ident :`.
                    if self.peek() == TokenKind::Ident && self.peek_at(1) == TokenKind::Colon {
                        let mut fields = Vec::new();
                        while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
                            let fsp = self.span();
                            let Some((f_idx, _)) = self.expect(TokenKind::Ident, "field name") else {
                                break;
                            };
                            let fname = self.interner.intern(self.text(f_idx));
                            if self.expect(TokenKind::Colon, "':'").is_none() {
                                break;
                            }
                            let expr = self.parse_expr(0);
                            fields.push(FieldInit {
                                name: fname,
                                expr,
                                span: fsp,
                            });
                            if !self.eat(TokenKind::Comma) {
                                break;
                            }
                        }
                        self.expect(TokenKind::RParen, "')'");
                        self.ast.add_expr(ExprKind::StructLit { name: sym, type_args, fields }, sp)
                    } else {
                        let mut args = Vec::new();
                        while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
                            let a_sp = self.span();
                            let is_move = self.eat(TokenKind::KwMove);
                            let expr = self.parse_expr(0);
                            args.push(CallArg {
                                is_move,
                                expr,
                                span: a_sp,
                            });
                            if !self.eat(TokenKind::Comma) {
                                break;
                            }
                        }
                        self.expect(TokenKind::RParen, "')'");
                        self.ast.add_expr(ExprKind::Call { callee: sym, type_args, args }, sp)
                    }
                } else if !type_args.is_empty() {
                    self.ast.add_expr(ExprKind::GenericRef { name: sym, type_args }, sp)
                } else {
                    self.ast.add_expr(ExprKind::Ident(sym), sp)
                }
            }
            TokenKind::LBracket => {
                self.bump();
                if self.eat(TokenKind::RBracket) {
                    self.diags.error("E0019", "empty array literal requires elements or `[val; len]`", sp);
                    return self.ast.add_expr(ExprKind::Error, sp);
                }
                let first = self.parse_expr(0);
                if self.eat(TokenKind::Semicolon) {
                    let len = if let Some((idx, l_sp)) = self.expect(TokenKind::IntLit, "repeat count") {
                        match decode_int_literal(self.text(idx)) {
                            Ok((v, None)) => v as u64,
                            _ => {
                                self.diags.error("E0006", "array repeat count must be an unsuffixed integer", l_sp);
                                0
                            }
                        }
                    } else {
                        0
                    };
                    self.expect(TokenKind::RBracket, "']'");
                    self.ast.add_expr(ExprKind::ArrayRepeat { value: first, len }, sp)
                } else {
                    let mut elems = vec![first];
                    while self.eat(TokenKind::Comma) {
                        if self.peek() == TokenKind::RBracket {
                            break;
                        }
                        elems.push(self.parse_expr(0));
                    }
                    self.expect(TokenKind::RBracket, "']'");
                    self.ast.add_expr(ExprKind::ArrayLit(elems), sp)
                }
            }
            TokenKind::LParen => {
                self.bump();
                if self.eat(TokenKind::RParen) {
                    self.ast.add_expr(ExprKind::UnitLit, sp)
                } else {
                    let inner = self.parse_expr(0);
                    self.expect(TokenKind::RParen, "')'");
                    inner
                }
            }
            other => {
                self.diags.error("E0019", format!("expected expression, found {other:?}"), sp);
                if other != TokenKind::Eof && other != TokenKind::Newline && other != TokenKind::Dedent {
                    self.bump();
                }
                self.ast.add_expr(ExprKind::Error, sp)
            }
        }
    }

    fn parse_if_stmt(&mut self) -> ExprId {
        let sp = self.span();
        self.bump(); // `if` or `elif`
        let cond = self.parse_expr(0);
        let Some(then_block) = self.parse_indented_block() else {
            return self.ast.add_expr(ExprKind::Error, sp);
        };
        self.skip_newlines();
        let else_block = if self.peek() == TokenKind::KwElif {
            let elif_sp = self.span();
            let elif_expr = self.parse_if_stmt();
            let elif_stmt = self.ast.add_stmt(StmtKind::Expr(elif_expr), elif_sp);
            Some(self.ast.add_block(BlockAst {
                stmts: vec![elif_stmt],
                tail: None,
                span: elif_sp,
            }))
        } else if self.eat(TokenKind::KwElse) {
            self.parse_indented_block()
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

    fn parse_match_stmt(&mut self) -> ExprId {
        let sp = self.span();
        self.bump(); // `match`
        let scrutinee = self.parse_expr(0);
        if self.expect(TokenKind::Colon, "':' (ADR-016)").is_none()
            || self.expect(TokenKind::Newline, "newline").is_none()
            || self.expect(TokenKind::Indent, "indented match arms").is_none()
        {
            return self.ast.add_expr(ExprKind::Error, sp);
        }
        let mut arms = Vec::new();
        while !matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
            self.skip_newlines();
            if matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
                break;
            }
            let a_sp = self.span();
            let pat = match self.peek() {
                TokenKind::KwTrue => {
                    self.bump();
                    PatternAst::Bool(true)
                }
                TokenKind::KwFalse => {
                    self.bump();
                    PatternAst::Bool(false)
                }
                TokenKind::Minus => {
                    self.bump();
                    if let Some((idx, _)) = self.expect(TokenKind::IntLit, "integer") {
                        let v = decode_int_literal(self.text(idx)).map(|(n, _)| -(n as i128)).unwrap_or(0);
                        PatternAst::Int(v)
                    } else {
                        PatternAst::Wildcard
                    }
                }
                TokenKind::IntLit => {
                    let (_, idx, _) = self.bump();
                    let v = decode_int_literal(self.text(idx)).map(|(n, _)| n as i128).unwrap_or(0);
                    PatternAst::Int(v)
                }
                TokenKind::Ident => {
                    let (_, idx, _) = self.bump();
                    let name = self.text(idx);
                    if name == "_" {
                        PatternAst::Wildcard
                    } else {
                        let enum_sym = self.interner.intern(name);
                        let type_args = self.parse_turbo_type_args();
                        if self.expect(TokenKind::Dot, "'.' in enum pattern `Enum.Variant`").is_none() {
                            self.sync_line();
                            continue;
                        }
                        let Some((v_idx, _)) = self.expect(TokenKind::Ident, "variant name") else {
                            self.sync_line();
                            continue;
                        };
                        let variant = self.interner.intern(self.text(v_idx));
                        let mut bindings = Vec::new();
                        if self.eat(TokenKind::LParen) {
                            while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
                                if let Some((b_idx, _)) = self.expect(TokenKind::Ident, "binding name") {
                                    bindings.push(self.interner.intern(self.text(b_idx)));
                                } else {
                                    break;
                                }
                                if !self.eat(TokenKind::Comma) {
                                    break;
                                }
                            }
                            self.expect(TokenKind::RParen, "')'");
                        }
                        PatternAst::Variant {
                            enum_name: enum_sym,
                            type_args,
                            variant,
                            bindings,
                        }
                    }
                }
                _ => {
                    self.diags.error("E0019", format!("expected match pattern, found {:?}", self.peek()), a_sp);
                    self.sync_line();
                    continue;
                }
            };
            let Some(body) = self.parse_indented_block() else {
                break;
            };
            arms.push(MatchArmAst { pat, body, span: a_sp });
        }
        self.expect(TokenKind::Dedent, "dedent");
        self.ast.add_expr(ExprKind::Match { scrutinee, arms }, sp)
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
        TokenKind::PipePipe | TokenKind::KwOr => (BinOp::Or, 1, 2),
        TokenKind::AmpAmp | TokenKind::KwAnd => (BinOp::And, 3, 4),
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
