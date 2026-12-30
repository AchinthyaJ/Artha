//! Hand-written LL(1) recursive-descent + Pratt parser for Artha v0.2
//! type-first indentation syntax (`ADR-017`, superseding `ADR-016`/`ADR-007`).
//!
//! Enforces `MAX_PARSE_DEPTH` on all recursive entry points (Correction 6).

use crate::ast::*;
use crate::lexer::{
    decode_char_literal, decode_int_literal, lex, split_interp_str, RawInterpPart, TokenKind,
    TokenStream,
};
use crate::{DiagSink, Interner, Span, Symbol, MAX_PARSE_DEPTH};

/// Parse a compiler-supplied module with a private identifier namespace.
pub fn parse_builtin(
    tokens: &TokenStream,
    source: &str,
    interner: &mut Interner,
    diags: &mut DiagSink,
) -> Ast {
    interner.parsing_builtin = true;
    let ast = parse(tokens, source, interner, diags);
    interner.parsing_builtin = false;
    ast
}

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

    fn bump(&mut self) -> (TokenKind, usize, Span) {
        let idx = self.pos.min(self.tokens.len().saturating_sub(1));
        let k = self.peek();
        let sp = self.span();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        (k, idx, sp)
    }

    fn eat(&mut self, kind: TokenKind) -> bool {
        if self.peek() == kind {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: TokenKind, what: &str) -> Option<(usize, Span)> {
        if self.peek() == kind {
            let (_, idx, sp) = self.bump();
            Some((idx, sp))
        } else {
            let sp = self.span();
            self.diags.rich(
                "E0010",
                format!("Expected {what}"),
                format!("Expected {what}, but found {:?}.", self.peek()),
                None,
                sp,
            );
            None
        }
    }

    fn enter_depth(&mut self, sp: Span) -> bool {
        if self.depth >= MAX_PARSE_DEPTH {
            self.diags.rich(
                "E0011",
                "Nesting too deep",
                format!("Code is nested deeper than the maximum limit ({MAX_PARSE_DEPTH})."),
                Some("Break deeply nested code into smaller functions.".to_owned()),
                sp,
            );
            return false;
        }
        self.depth += 1;
        true
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(), TokenKind::Newline) {
            self.bump();
        }
    }

    fn sync_line(&mut self) {
        while !matches!(
            self.peek(),
            TokenKind::Newline | TokenKind::Dedent | TokenKind::Eof
        ) {
            self.bump();
        }
        if self.peek() == TokenKind::Newline {
            self.bump();
        }
    }

    fn sync_item(&mut self) {
        let mut guard = 0usize;
        while !matches!(
            self.peek(),
            TokenKind::KwFn
                | TokenKind::KwStruct
                | TokenKind::KwEnum
                | TokenKind::KwExtern
                | TokenKind::KwImpl
                | TokenKind::KwImport
                | TokenKind::KwConst
                | TokenKind::KwType
                | TokenKind::KwPub
                | TokenKind::Hash
                | TokenKind::Eof
        ) && guard < 1024
        {
            self.bump();
            guard += 1;
        }
        if self.peek() == TokenKind::Eof {
            return;
        }
        if guard == 0 {
            self.bump();
        }
    }

    fn parse_program(&mut self) {
        loop {
            self.skip_newlines();
            if self.peek() == TokenKind::Eof {
                break;
            }
            let before = self.pos;
            self.parse_item();
            if self.pos == before && self.peek() != TokenKind::Eof {
                self.bump();
            }
        }
    }

    fn parse_attrs(&mut self) -> (bool, ReprKind, bool) {
        let mut no_mangle = false;
        let mut repr = ReprKind::Artha;
        let mut unsafe_send = false;
        while self.eat(TokenKind::Hash) {
            if self.expect(TokenKind::LBracket, "'['").is_none() {
                continue;
            }
            if let Some((idx, sp)) = self.expect(TokenKind::Ident, "attribute name") {
                match self.text(idx) {
                    "no_mangle" => no_mangle = true,
                    "unsafe_send" => unsafe_send = true,
                    "link" => {
                        if self.eat(TokenKind::LParen) {
                            if let Some((k_idx, k_sp)) = self.expect(TokenKind::Ident, "link key") {
                                let key = self.text(k_idx).to_owned();
                                self.expect(TokenKind::Eq, "'='");
                                if self.peek() == TokenKind::StrLit {
                                    let (_, v_idx, _) = self.bump();
                                    let raw = self.text(v_idx);
                                    let val = raw.trim_matches('"').to_owned();
                                    let lib = match key.as_str() {
                                        "name" => Some(LinkLib::System(val)),
                                        "native" => Some(LinkLib::Native(val)),
                                        other => {
                                            self.diags.rich(
                                                "E0020",
                                                "Unknown link key",
                                                format!("'#[link({other} = ...)]' is not supported."),
                                                Some("#[link(name = \"m\")] or #[link(native = \"artha_sys\")]".to_owned()),
                                                k_sp,
                                            );
                                            None
                                        }
                                    };
                                    if let Some(lib) = lib {
                                        if !self.ast.link_libs.contains(&lib) {
                                            self.ast.link_libs.push(lib.clone());
                                        }
                                        let fl = (k_sp.file, lib);
                                        if !self.ast.file_link_libs.contains(&fl) {
                                            self.ast.file_link_libs.push(fl);
                                        }
                                    }
                                } else {
                                    self.diags.error("E0020", "expected string literal in #[link(...)]", self.span());
                                }
                            }
                            self.expect(TokenKind::RParen, "')'");
                        }
                    }
                    "repr" => {
                        if self.eat(TokenKind::LParen) {
                            if let Some((r_idx, r_sp)) = self.expect(TokenKind::Ident, "repr kind") {
                                match self.text(r_idx) {
                                    "C" => repr = ReprKind::C,
                                    "artha" => repr = ReprKind::Artha,
                                    other => self.diags.rich(
                                        "E0020",
                                        "Unknown representation",
                                        format!("'#[repr({other})]' is not supported."),
                                        Some("#[repr(C)] or #[repr(artha)]".to_owned()),
                                        r_sp,
                                    ),
                                }
                            }
                            self.expect(TokenKind::RParen, "')'");
                        }
                    }
                    other => self.diags.rich(
                        "E0020",
                        "Unknown attribute",
                        format!("Attribute '#[{other}]' is not recognized."),
                        None,
                        sp,
                    ),
                }
            }
            self.expect(TokenKind::RBracket, "']'");
            self.skip_newlines();
        }
        (no_mangle, repr, unsafe_send)
    }

    fn parse_item(&mut self) {
        let (no_mangle, repr, unsafe_send) = self.parse_attrs();
        let is_pub = self.eat(TokenKind::KwPub);
        match self.peek() {
            TokenKind::KwFn => {
                if let Some(decl) = self.parse_fn_decl(is_pub, false, no_mangle) {
                    self.ast.fns.push(decl);
                }
            }
            TokenKind::KwStruct => {
                if let Some(sd) = self.parse_struct_decl(is_pub, repr, unsafe_send) {
                    self.ast.structs.push(sd);
                }
            }
            TokenKind::KwEnum => {
                if let Some(ed) = self.parse_enum_decl(is_pub) {
                    self.ast.enums.push(ed);
                }
            }
            TokenKind::KwType => {
                if let Some(ta) = self.parse_type_alias(is_pub) {
                    self.ast.type_aliases.push(ta);
                } else {
                    self.sync_line();
                }
            }
            TokenKind::KwConst => {
                if let Some(c) = self.parse_top_const(is_pub) {
                    self.ast.consts.push(c);
                } else {
                    self.sync_line();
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
                        self.diags.rich(
                            "E0012",
                            "Unsupported foreign ABI",
                            format!("ABI {raw} is not supported; only \"C\" is available."),
                            Some("extern \"C\":".to_owned()),
                            sp,
                        );
                        false
                    }
                } else {
                    self.diags.rich(
                        "E0012",
                        "Missing ABI name",
                        "Expected \"C\" after `extern`.",
                        Some("extern \"C\":".to_owned()),
                        start,
                    );
                    false
                };
                if self.expect(TokenKind::Colon, "':'").is_none() {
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
                    let mut alias = None;
                    let mut items = None;
                    if self.eat(TokenKind::KwAs) {
                        alias = self
                            .expect(TokenKind::Ident, "alias name")
                            .map(|(aidx, _)| self.interner.intern(self.text(aidx)));
                    } else if self.eat(TokenKind::LParen) {
                        let mut list = Vec::new();
                        if self.peek() != TokenKind::RParen {
                            loop {
                                let Some((i_idx, _)) = self.expect(TokenKind::Ident, "imported item name") else {
                                    break;
                                };
                                let orig = self.interner.intern(self.text(i_idx));
                                let local = if self.eat(TokenKind::KwAs) {
                                    self.expect(TokenKind::Ident, "item alias")
                                        .map(|(aidx, _)| self.interner.intern(self.text(aidx)))
                                } else {
                                    None
                                };
                                list.push((orig, local));
                                if !self.eat(TokenKind::Comma) {
                                    break;
                                }
                                if self.peek() == TokenKind::RParen {
                                    break;
                                }
                            }
                        }
                        self.expect(TokenKind::RParen, "')'");
                        items = Some(list);
                    }
                    self.ast.imports.push(ImportDecl { path, alias, items, span: sp });
                }
                self.expect_end_of_line();
            }
            TokenKind::KwInterface => {
                let sp = self.span();
                self.diags.rich(
                    "E0099",
                    "Interfaces not yet implemented",
                    "Interface declarations are planned for Phase C.",
                    None,
                    sp,
                );
                self.bump();
                self.sync_item();
            }
            _ => {
                let sp = self.span();
                self.diags.rich(
                    "E0013",
                    "Unexpected top-level item",
                    format!("Found {:?} where a function, struct, enum, import, const, or type alias was expected.", self.peek()),
                    None,
                    sp,
                );
                self.sync_item();
            }
        }
    }

    fn parse_type_alias(&mut self, is_pub: bool) -> Option<TypeAliasDecl> {
        let (_, _, sp) = self.bump(); // `type`
        let (name_idx, _) = self.expect(TokenKind::Ident, "type alias name")?;
        let name = self.interner.intern(self.text(name_idx));
        self.expect(TokenKind::Eq, "'='")?;
        let ty = self.parse_type()?;
        self.expect_end_of_line();
        Some(TypeAliasDecl { is_pub, name, ty, span: sp })
    }

    fn parse_top_const(&mut self, is_pub: bool) -> Option<ConstDecl> {
        let (_, _, sp) = self.bump(); // `const`
        let (ty, name, width_override) = self.parse_decl_header()?;
        self.expect(TokenKind::Eq, "'='")?;
        let init = self.parse_expr(0);
        self.expect_end_of_line();
        Some(ConstDecl {
            is_pub,
            ty,
            name,
            width_override,
            init,
            span: sp,
        })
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

    fn clone_self_type_args(&self) -> Vec<TypeAstId> {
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
        self.expect(TokenKind::Colon, "':'")?;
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
        self.expect(TokenKind::Colon, "':'")?;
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
                    // Allow optional named variant payload field: `Connected(str address)` (ADR-017).
                    if self.peek() == TokenKind::Ident {
                        self.bump();
                    }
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

    fn parse_struct_decl(&mut self, is_pub: bool, repr: ReprKind, unsafe_send: bool) -> Option<StructDecl> {
        let (_, _, start) = self.bump(); // `struct`
        let (name_idx, _) = self.expect(TokenKind::Ident, "struct name")?;
        let name = self.interner.intern(self.text(name_idx));
        let type_params = self.parse_type_params();

        let mut interfaces = Vec::new();
        if self.eat(TokenKind::KwImplements) {
            while let Some((i_idx, _)) = self.expect(TokenKind::Ident, "interface name") {
                interfaces.push(self.interner.intern(self.text(i_idx)));
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
        }

        self.expect(TokenKind::Colon, "':'")?;
        self.expect(TokenKind::Newline, "newline")?;
        self.expect(TokenKind::Indent, "indented struct body")?;

        let prev_target = self.current_impl_target.replace(name);
        let mut self_args = Vec::with_capacity(type_params.len());
        for &tp in &type_params {
            self_args.push(self.ast.add_type(TypeAstKind::Named(tp), start));
        }
        let prev_args = std::mem::replace(&mut self.current_impl_args, self_args);

        let mut fields = Vec::new();
        let mut methods = Vec::new();
        while !matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
            self.skip_newlines();
            if matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
                break;
            }
            let f_pub = self.eat(TokenKind::KwPub);
            if self.peek() == TokenKind::KwFn {
                if let Some(m) = self.parse_fn_decl(f_pub, false, false) {
                    methods.push(m);
                } else {
                    self.sync_line();
                }
                continue;
            }
            let f_sp = self.span();
            let Some(ty) = self.parse_type() else {
                self.sync_line();
                continue;
            };
            let Some((fn_idx, _)) = self.expect(TokenKind::Ident, "field name") else {
                self.sync_line();
                continue;
            };
            let fname = self.interner.intern(self.text(fn_idx));
            let width_override = if self.eat(TokenKind::Colon) {
                let (w_idx, _) = self.expect(TokenKind::Ident, "numeric width override (e.g. i8, u16, f32)")?;
                Some(self.interner.intern(self.text(w_idx)))
            } else {
                None
            };
            let default = if self.eat(TokenKind::Eq) {
                Some(self.parse_expr(0))
            } else {
                None
            };
            fields.push(FieldDecl {
                is_pub: f_pub,
                name: fname,
                ty,
                width_override,
                default,
                span: f_sp,
            });
            self.eat(TokenKind::Comma);
            self.expect_end_of_line();
        }
        self.expect(TokenKind::Dedent, "dedent");
        self.current_impl_target = prev_target;
        self.current_impl_args = prev_args;
        Some(StructDecl {
            is_pub,
            repr,
            unsafe_send,
            name,
            type_params,
            interfaces,
            fields,
            methods,
            span: start,
        })
    }

    fn lookahead_has_explicit_ret(&self) -> bool {
        match self.peek() {
            TokenKind::Star | TokenKind::Bang => true,
            TokenKind::LParen => self.peek_at(1) == TokenKind::RParen,
            // `fn Self new(...)`: an associated constructor returning the enclosing type.
            TokenKind::KwSelfUpper => self.peek_at(1) == TokenKind::Ident,
            TokenKind::Ident => {
                let mut off = 1usize;
                while self.peek_at(off) == TokenKind::LBracket {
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
                self.peek_at(off) == TokenKind::Ident
            }
            _ => false,
        }
    }

    fn parse_fn_decl(&mut self, is_pub: bool, is_extern_c: bool, no_mangle: bool) -> Option<FnDecl> {
        let (_, _, start) = self.bump(); // `fn`
        if self.peek() == TokenKind::Dot {
            self.diags.rich(
                "E0014",
                "Invalid function declaration",
                "Legacy `fn.name` syntax was removed.",
                Some("fn name(int a, int b):".to_owned()),
                self.span(),
            );
            self.bump();
        }

        // ADR-017: optional explicit return type BEFORE the function name (`fn int add(...)`).
        let ret = if self.lookahead_has_explicit_ret() {
            Some(self.parse_type()?)
        } else {
            None
        };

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
                    self.diags.error("E0013", "`self` parameter is only valid inside a `struct` or `impl` block", ssp);
                    self.ast.add_type(TypeAstKind::Error, ssp)
                };
                (ssym, sty)
            } else {
                // ADR-017 type-first parameter: `int a`, `Player player`, `*const u8 text`.
                let ty = self.parse_type()?;
                if self.peek() == TokenKind::Colon {
                    let csp = self.span();
                    self.diags.rich(
                        "E0014",
                        "Outdated parameter syntax",
                        "Artha v0.2 uses type-first parameters instead of `name: Type`.",
                        Some("fn add(int a, int b):".to_owned()),
                        csp,
                    );
                    self.bump();
                    let _ = self.parse_type();
                    let dummy = self.interner.intern("_err");
                    (dummy, ty)
                } else {
                    let (pname_idx, _) = self.expect(TokenKind::Ident, "parameter name")?;
                    (self.interner.intern(self.text(pname_idx)), ty)
                }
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

        if self.peek() == TokenKind::Arrow {
            let asp = self.span();
            self.diags.rich(
                "E0014",
                "Return type goes before the function name",
                "Artha v0.2 does not use `->` return-type syntax.",
                Some("fn int add(int a, int b):".to_owned()),
                asp,
            );
            self.bump();
            let _ = self.parse_type();
        }

        let body = if is_extern_c {
            self.eat(TokenKind::Semicolon);
            self.expect_end_of_line();
            None
        } else {
            if self.peek() == TokenKind::LBrace {
                self.diags.rich(
                    "E0015",
                    "Code blocks use indentation, not braces",
                    "Braces `{}` are only used for map literals and string interpolation.",
                    Some("Use `:` followed by an indented block.".to_owned()),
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
            is_mono_instance: false,
            span: start,
        })
    }

    fn parse_type(&mut self) -> Option<TypeAstId> {
        let sp = self.span();
        if !self.enter_depth(sp) {
            return Some(self.ast.add_type(TypeAstKind::Error, sp));
        }
        let mut res = match self.peek() {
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
                    self.diags.error("E0013", "`Self` is only valid inside a `struct` or `impl` block", sp);
                    self.ast.add_type(TypeAstKind::Error, sp)
                }
            }
            TokenKind::Ident => {
                let (_, idx, sp) = self.bump();
                let name = self.text(idx);
                if (name == "Slice" || name == "MutSlice") && self.eat(TokenKind::LBracket) {
                    let elem = self.parse_type()?;
                    self.expect(TokenKind::RBracket, "']'");
                    self.ast.add_type(
                        TypeAstKind::Slice {
                            elem,
                            mutable: name == "MutSlice",
                        },
                        sp,
                    )
                } else {
                    let sym = self.interner.intern(name);
                    if self.peek() == TokenKind::LBracket
                        && self.peek_at(1) != TokenKind::RBracket
                        && !(self.peek_at(1) == TokenKind::IntLit && self.peek_at(2) == TokenKind::RBracket)
                    {
                        self.bump(); // `[`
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
                } else {
                    self.expect(TokenKind::KwConst, "'const' or 'mut' after '*'");
                    false
                };
                let inner = self.parse_type()?;
                self.ast.add_type(TypeAstKind::RawPtr { mutable, inner }, sp)
            }
            other => {
                self.diags.rich(
                    "E0016",
                    "Expected a type",
                    format!("Found {:?} where a type name was expected.", other),
                    Some("Examples: int, uint, float, bool, str, int[5], int[]".to_owned()),
                    sp,
                );
                self.leave_depth();
                return None;
            }
        };

        // Postfix array dimensions: `int[5]`, `int[]`, `int[16][16][16]` (ADR-017 §9).
        while self.peek() == TokenKind::LBracket {
            let asp = self.span();
            if self.peek_at(1) == TokenKind::RBracket {
                self.bump();
                self.bump();
                res = self.ast.add_type(TypeAstKind::GrowArray { elem: res }, asp);
            } else if self.peek_at(1) == TokenKind::IntLit && self.peek_at(2) == TokenKind::RBracket {
                self.bump();
                let (_, l_idx, l_sp) = self.bump();
                self.bump();
                let len = match decode_int_literal(self.text(l_idx)) {
                    Ok((v, None)) if v <= u64::MAX as u128 => v as u64,
                    Ok((v, None)) => {
                        self.diags.error("E0006", format!("array size {v} exceeds u64::MAX"), l_sp);
                        0
                    }
                    _ => {
                        self.diags.error("E0006", "array size must be a whole number without a suffix", l_sp);
                        0
                    }
                };
                res = self.ast.add_type(TypeAstKind::Array { elem: res, len }, asp);
            } else {
                break;
            }
        }

        self.leave_depth();
        Some(res)
    }

    fn parse_decl_header(&mut self) -> Option<(Option<TypeAstId>, Symbol, Option<Symbol>)> {
        let ty = self.parse_type()?;
        let (name_idx, _) = self.expect(TokenKind::Ident, "variable name")?;
        let name = self.interner.intern(self.text(name_idx));
        let width_override = if self.eat(TokenKind::Colon) {
            let (w_idx, _) = self.expect(TokenKind::Ident, "numeric width override (e.g. i8, u16, f32)")?;
            Some(self.interner.intern(self.text(w_idx)))
        } else {
            None
        };
        Some((Some(ty), name, width_override))
    }

    /// True if current statement begins with a type-first variable declaration (`int x`, `int[5] a`, `Pair[int, str] p`, `*mut i32 p`).
    fn lookahead_is_var_decl(&self) -> bool {
        let mut off;
        match self.peek_at(0) {
            TokenKind::Star => {
                if !matches!(self.peek_at(1), TokenKind::KwConst | TokenKind::KwMut) {
                    return false;
                }
                off = 2;
                while self.peek_at(off) == TokenKind::Star {
                    if !matches!(self.peek_at(off + 1), TokenKind::KwConst | TokenKind::KwMut) {
                        return false;
                    }
                    off += 2;
                }
                if self.peek_at(off) != TokenKind::Ident {
                    return false;
                }
                off += 1;
            }
            TokenKind::Ident => {
                off = 1;
            }
            _ => return false,
        }
        // Skip zero or more `[...]` segments (generic type args, `[5]`, `[]`).
        while self.peek_at(off) == TokenKind::LBracket {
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
        self.peek_at(off) == TokenKind::Ident
    }

    fn lookahead_is_place_assign_or_incdec(&self) -> bool {
        if !matches!(self.peek(), TokenKind::Ident | TokenKind::KwSelfLower) {
            return false;
        }
        let mut off = 1;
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
            || matches!(self.peek_at(off), TokenKind::PlusPlus | TokenKind::MinusMinus)
    }

    fn parse_paren_cond(&mut self, kw: &str) -> ExprId {
        if !self.eat(TokenKind::LParen) {
            self.diags.rich(
                "E0010",
                format!("Missing parentheses after `{kw}`"),
                format!("In Artha v0.2, `{kw}` conditions are written inside parentheses."),
                Some(format!("{kw}(condition):")),
                self.span(),
            );
            return self.parse_expr(0);
        }
        let e = self.parse_expr(0);
        self.expect(TokenKind::RParen, "')'");
        e
    }

    fn parse_indented_block(&mut self) -> Option<BlockId> {
        let start = self.span();
        if !self.enter_depth(start) {
            return None;
        }
        if self.expect(TokenKind::Colon, "':'").is_none() {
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
                TokenKind::KwLet => {
                    let sp = self.span();
                    self.diags.rich(
                        "E0014",
                        "The `let` keyword is not used in Artha v0.2",
                        "Declare variables with a type (e.g. `int x = 10`) or plain assignment (`x = 10`).",
                        Some("int x = 10".to_owned()),
                        sp,
                    );
                    self.sync_line();
                }
                TokenKind::KwConst => {
                    let (_, _, sp) = self.bump();
                    if self.lookahead_is_var_decl() {
                        if let Some((ty, name, width_override)) = self.parse_decl_header() {
                            self.expect(TokenKind::Eq, "'='");
                            let init = self.parse_expr(0);
                            self.expect_end_of_line();
                            stmts.push(self.ast.add_stmt(
                                StmtKind::VarDecl {
                                    is_const: true,
                                    ty,
                                    name,
                                    width_override,
                                    init: Some(init),
                                },
                                sp,
                            ));
                        } else {
                            self.sync_line();
                        }
                    } else if let Some((name_idx, _)) = self.expect(TokenKind::Ident, "constant name") {
                        let name = self.interner.intern(self.text(name_idx));
                        self.expect(TokenKind::Eq, "'='");
                        let init = self.parse_expr(0);
                        self.expect_end_of_line();
                        stmts.push(self.ast.add_stmt(
                            StmtKind::VarDecl {
                                is_const: true,
                                ty: None,
                                name,
                                width_override: None,
                                init: Some(init),
                            },
                            sp,
                        ));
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
                    let cond = self.parse_paren_cond("while");
                    if let Some(body) = self.parse_indented_block() {
                        let e = self.ast.add_expr(ExprKind::While { cond, body }, sp);
                        stmts.push(self.ast.add_stmt(StmtKind::Expr(e), sp));
                    }
                }
                TokenKind::KwLoop => {
                    let sp = self.span();
                    self.bump();
                    if let Some(body) = self.parse_indented_block() {
                        let e = self.ast.add_expr(ExprKind::Loop { body }, sp);
                        stmts.push(self.ast.add_stmt(StmtKind::Expr(e), sp));
                    }
                }
                TokenKind::KwFor => {
                    let sp = self.span();
                    if let Some(e) = self.parse_for_stmt() {
                        stmts.push(self.ast.add_stmt(StmtKind::Expr(e), sp));
                    }
                }
                TokenKind::KwUnsafe => {
                    let sp = self.span();
                    self.bump();
                    if let Some(body) = self.parse_indented_block() {
                        let e = self.ast.add_expr(ExprKind::Unsafe { body }, sp);
                        stmts.push(self.ast.add_stmt(StmtKind::Expr(e), sp));
                    }
                }
                _ if self.lookahead_is_var_decl() => {
                    let sp = self.span();
                    if let Some((ty, name, width_override)) = self.parse_decl_header() {
                        let init = if self.eat(TokenKind::Eq) {
                            Some(self.parse_expr(0))
                        } else {
                            None
                        };
                        self.expect_end_of_line();
                        stmts.push(self.ast.add_stmt(
                            StmtKind::VarDecl {
                                is_const: false,
                                ty,
                                name,
                                width_override,
                                init,
                            },
                            sp,
                        ));
                    } else {
                        self.sync_line();
                    }
                }
                TokenKind::Ident | TokenKind::KwSelfLower if self.lookahead_is_place_assign_or_incdec() => {
                    let (tk, name_idx, sp) = self.bump();
                    let target = if tk == TokenKind::KwSelfLower {
                        self.interner.intern("self")
                    } else {
                        self.interner.intern(self.text(name_idx))
                    };
                    let mut fields = Vec::new();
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
                    if self.eat(TokenKind::PlusPlus) {
                        self.expect_end_of_line();
                        stmts.push(self.ast.add_stmt(
                            StmtKind::IncDec { target, fields, index, is_inc: true },
                            sp,
                        ));
                    } else if self.eat(TokenKind::MinusMinus) {
                        self.expect_end_of_line();
                        stmts.push(self.ast.add_stmt(
                            StmtKind::IncDec { target, fields, index, is_inc: false },
                            sp,
                        ));
                    } else {
                        let (op_kind, _, _) = self.bump();
                        let op = tok_to_assign_op(op_kind);
                        let value = self.parse_expr(0);
                        self.expect_end_of_line();
                        stmts.push(self.ast.add_stmt(
                            StmtKind::Assign {
                                target,
                                ty: None,
                                fields,
                                index,
                                op,
                                value,
                            },
                            sp,
                        ));
                    }
                }
                _ => {
                    let expr = self.parse_expr(0);
                    let esp = self.ast.exprs[expr.0 as usize].span;
                    if is_assign_op(self.peek()) {
                        if let ExprKind::Unary { op: UnaryOp::Deref, expr: ptr } =
                            self.ast.exprs[expr.0 as usize].kind
                        {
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

    fn parse_for_step(&mut self) -> Option<ForStepAst> {
        let sp = self.span();
        let (v_idx, _) = self.expect(TokenKind::Ident, "loop variable in step clause")?;
        let var = self.interner.intern(self.text(v_idx));
        let kind = if self.eat(TokenKind::PlusPlus) {
            ForStepKind::Inc
        } else if self.eat(TokenKind::MinusMinus) {
            ForStepKind::Dec
        } else if self.eat(TokenKind::PlusEq) {
            ForStepKind::Add(self.parse_expr(0))
        } else if self.eat(TokenKind::MinusEq) {
            ForStepKind::Sub(self.parse_expr(0))
        } else {
            self.diags.rich(
                "E0019",
                "Invalid loop step",
                "Expected `++`, `--`, `+= step`, or `-= step` in `for` loop.",
                Some("for i in (10, i += 2):".to_owned()),
                self.span(),
            );
            return None;
        };
        Some(ForStepAst { var, kind, span: sp })
    }

    fn lookahead_is_for_step(&self) -> bool {
        self.peek() == TokenKind::Ident
            && matches!(
                self.peek_at(1),
                TokenKind::PlusPlus | TokenKind::MinusMinus | TokenKind::PlusEq | TokenKind::MinusEq
            )
    }

    fn parse_for_stmt(&mut self) -> Option<ExprId> {
        let sp = self.span();
        self.bump(); // `for`
        let (var_idx, _) = self.expect(TokenKind::Ident, "loop variable")?;
        let var = self.interner.intern(self.text(var_idx));
        self.expect(TokenKind::KwIn, "'in'")?;

        if !self.eat(TokenKind::LParen) {
            // Check for removed `..` / `..=` range syntax to give an actionable migration error.
            let _ = self.parse_expr(0);
            if matches!(self.peek(), TokenKind::DotDot | TokenKind::DotDotEq) {
                self.diags.rich(
                    "E0014",
                    "Range syntax `..` was removed in Artha v0.2",
                    "Use the unified parenthesized `for` loop syntax instead.",
                    Some("for i in (10):  or  for i in (5, 10, i++):".to_owned()),
                    self.span(),
                );
                self.sync_line();
                return None;
            }
            self.diags.rich(
                "E0010",
                "Missing parentheses in `for` loop",
                "Artha v0.2 wraps the `for` loop specification in parentheses.",
                Some("for i in (10):".to_owned()),
                self.span(),
            );
            self.sync_line();
            return None;
        }

        let first = self.parse_expr(0);
        if matches!(self.peek(), TokenKind::DotDot | TokenKind::DotDotEq) {
            self.diags.rich(
                "E0014",
                "Range syntax `..` was removed in Artha v0.2",
                "Use `(end)` or `(start, end, i++)` inside `for`.",
                Some("for i in (0, 10, i++):".to_owned()),
                self.span(),
            );
            self.sync_line();
            return None;
        }
        let spec = if self.eat(TokenKind::Comma) {
            if self.lookahead_is_for_step() {
                let step = self.parse_for_step()?;
                ForSpecAst::CountStep { end: first, step }
            } else {
                let second = self.parse_expr(0);
                self.expect(TokenKind::Comma, "',' before step clause (e.g. `i++`)")?;
                let step = self.parse_for_step()?;
                ForSpecAst::RangeStep {
                    start: first,
                    end: second,
                    step,
                }
            }
        } else {
            ForSpecAst::Single(first)
        };
        self.expect(TokenKind::RParen, "')'")?;
        let body = self.parse_indented_block()?;
        Some(self.ast.add_expr(ExprKind::For { var, spec, body }, sp))
    }

    fn expect_end_of_line(&mut self) {
        if matches!(self.peek(), TokenKind::Newline) {
            self.bump();
        } else if matches!(self.peek(), TokenKind::Dedent | TokenKind::Eof) {
        } else {
            self.diags.error(
                "E0018",
                format!("expected end of line, found {:?}", self.peek()),
                self.span(),
            );
            self.sync_line();
        }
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

    fn parse_embedded_expr(&mut self, snippet: &str, sp: Span) -> ExprId {
        if self.depth >= MAX_PARSE_DEPTH {
            self.diags.rich(
                "E0011",
                "Nesting too deep",
                "String interpolation nesting exceeded MAX_PARSE_DEPTH.",
                None,
                sp,
            );
            return self.ast.add_expr(ExprKind::Error, sp);
        }
        let mut sub_diags = DiagSink::new();
        let mut sub_tokens = lex(sp.file, snippet, &mut sub_diags);
        for start in &mut sub_tokens.starts {
            *start += sp.start;
        }
        if sub_diags.has_errors() {
            for d in sub_diags.diagnostics {
                self.diags.error(d.code, d.message, sp);
            }
            return self.ast.add_expr(ExprKind::Error, sp);
        }
        let mut sub_p = Parser {
            tokens: &sub_tokens,
            source: self.source,
            interner: self.interner,
            diags: self.diags,
            pos: 0,
            depth: self.depth + 1,
            current_impl_target: self.current_impl_target,
            current_impl_args: self.current_impl_args.clone(),
            ast: std::mem::take(&mut self.ast),
        };
        let eid = sub_p.parse_expr(0);
        sub_p.skip_newlines();
        if sub_p.peek() != TokenKind::Eof {
            sub_p.diags.error("E0009", "unexpected token in interpolation", sub_p.span());
        }
        self.ast = sub_p.ast;
        eid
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
                        self.diags.error("E0007", format!("invalid decimal literal '{raw}'"), sp);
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
            TokenKind::CharLit => {
                let (_, idx, sp) = self.bump();
                match decode_char_literal(self.text(idx)) {
                    Ok(ch) => self.ast.add_expr(ExprKind::CharLit(ch), sp),
                    Err(msg) => {
                        self.diags.error("E0005", msg, sp);
                        self.ast.add_expr(ExprKind::Error, sp)
                    }
                }
            }
            TokenKind::StrLit => {
                let (_, idx, sp) = self.bump();
                let raw = self.text(idx);
                match split_interp_str(raw) {
                    Ok(Some(raw_parts)) => {
                        let mut parts = Vec::with_capacity(raw_parts.len());
                        for rp in raw_parts {
                            match rp {
                                RawInterpPart::Lit(bytes) => parts.push(InterpPart::Lit(bytes)),
                                RawInterpPart::Expr(range) => {
                                    let part = Span::new(sp.file, sp.start + range.start as u32, sp.start + range.end as u32);
                                    let eid = self.parse_embedded_expr(&raw[range], part);
                                    parts.push(InterpPart::Expr(eid));
                                }
                            }
                        }
                        self.ast.add_expr(ExprKind::InterpStr(parts), sp)
                    }
                    Ok(None) => {
                        let sym = self.interner.intern(raw);
                        self.ast.add_expr(ExprKind::StrLit(sym), sp)
                    }
                    Err(msg) => {
                        self.diags.error("E0009", msg, sp);
                        self.ast.add_expr(ExprKind::Error, sp)
                    }
                }
            }
            TokenKind::LBrace => {
                self.bump();
                let mut pairs = Vec::new();
                while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
                    let k = self.parse_expr(0);
                    self.expect(TokenKind::Colon, "':' in map literal");
                    let v = self.parse_expr(0);
                    pairs.push((k, v));
                    if !self.eat(TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(TokenKind::RBrace, "'}'");
                self.ast.add_expr(ExprKind::MapLit(pairs), sp)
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
                        self.diags.error("E0013", "`Self` only valid inside a `struct` or `impl` block", sp);
                        (self.interner.intern("Self"), Vec::new())
                    }
                } else {
                    let s = self.interner.intern(self.text(idx));
                    let ta = self.parse_turbo_type_args();
                    (s, ta)
                };
                if self.eat(TokenKind::LParen) {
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
                            fields.push(FieldInit { name: fname, expr, span: fsp });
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
                            args.push(CallArg { is_move, expr, span: a_sp });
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
                    return self.ast.add_expr(ExprKind::ArrayLit(Vec::new()), sp);
                }
                let first = self.parse_expr(0);
                if self.eat(TokenKind::Semicolon) {
                    let len = if let Some((idx, l_sp)) = self.expect(TokenKind::IntLit, "repeat count") {
                        match decode_int_literal(self.text(idx)) {
                            Ok((v, None)) if v <= u64::MAX as u128 => v as u64,
                            Ok((v, None)) => {
                                self.diags.error("E0006", format!("array repeat count {v} exceeds u64::MAX"), l_sp);
                                0
                            }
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
            TokenKind::KwTry => {
                self.bump();
                let inner = self.parse_expr(21);
                self.ast.add_expr(ExprKind::Try(inner), sp)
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
        let is_elif = self.peek() == TokenKind::KwElif;
        self.bump(); // `if` or `elif`
        let cond = self.parse_paren_cond(if is_elif { "elif" } else { "if" });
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
        let scrutinee = self.parse_paren_cond("match");
        if self.expect(TokenKind::Colon, "':'").is_none()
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
            let pat = if self.eat(TokenKind::KwDefault) {
                PatternAst::Wildcard
            } else {
                if !self.eat(TokenKind::KwCase) {
                    self.diags.rich(
                        "E0019",
                        "Expected `case` or `default` in `match`",
                        "Each branch inside `match(value):` starts with `case <pattern>:` or `default:`.",
                        Some("case GameState.Playing:".to_owned()),
                        a_sp,
                    );
                    self.sync_line();
                    continue;
                }
                match self.peek() {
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
                        if let Some((idx, l_sp)) = self.expect(TokenKind::IntLit, "integer") {
                            let v = match decode_int_literal(self.text(idx)) {
                                Ok((n, _)) if n <= (i128::MAX as u128) + 1 => {
                                    0i128.wrapping_sub(n as i128)
                                }
                                Ok((n, _)) => {
                                    self.diags.error("E0008", format!("match pattern -{n} out of range for i128"), l_sp);
                                    0
                                }
                                Err(msg) => {
                                    self.diags.error("E0006", msg, l_sp);
                                    0
                                }
                            };
                            PatternAst::Int(v)
                        } else {
                            PatternAst::Wildcard
                        }
                    }
                    TokenKind::IntLit => {
                        let (_, idx, l_sp) = self.bump();
                        let v = match decode_int_literal(self.text(idx)) {
                            Ok((n, _)) if n <= i128::MAX as u128 => n as i128,
                            Ok((n, _)) => {
                                self.diags.error("E0008", format!("match pattern {n} out of range for i128"), l_sp);
                                0
                            }
                            Err(msg) => {
                                self.diags.error("E0006", msg, l_sp);
                                0
                            }
                        };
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
