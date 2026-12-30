#![deny(unsafe_code)]

//! Demand-driven, canonical-deduplicated monomorphization (`ADR-012`).
//!
//! Expands generic `struct`, `enum`, `fn`, and `impl[T]` templates into flat
//! concrete AST declarations before type checking so every existing check
//! (`E0410`, `E0411`, `E0412`, `E0401`, `E0072`, `E0510`, `Drop`, `AIR` verifier,
//! `LLVMVerifyModule`) applies uniformly without duplicating logic.
//!
//! Enforces `MAX_MONO_DEPTH = 128` (`E0275`) and records raw vs deduplicated counts.

use artha_syntax::ast::*;
use artha_syntax::{DiagSink, Interner, Span, Symbol};
use std::collections::{HashMap, HashSet};

pub const MAX_MONO_DEPTH: u32 = 128;

pub struct MonoResult {
    pub ast: Ast,
    pub enum_base_names: HashMap<Symbol, Symbol>,
    pub mono_types: HashSet<Symbol>,
    pub raw_requests: u64,
    pub unique_insts: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum CanonTy {
    Named(Symbol),
    Generic(Symbol, Vec<CanonTy>),
    Unit,
    Never,
    Array(Box<CanonTy>, u64),
    GrowArray(Box<CanonTy>),
    Slice(Box<CanonTy>, bool),
    RawPtr(Box<CanonTy>, bool),
    Error,
}

impl CanonTy {
    fn mangle(&self, interner: &Interner) -> String {
        match self {
            CanonTy::Named(s) => match interner.get(*s) {
                "int" => "i32".to_owned(),
                "uint" => "u32".to_owned(),
                "float" => "f64".to_owned(),
                "str" => "$Str".to_owned(),
                other => other.to_owned(),
            },
            CanonTy::Generic(s, args) => {
                let mut out = interner.get(*s).to_owned();
                for a in args {
                    out.push_str("__");
                    out.push_str(&a.mangle(interner));
                }
                out
            }
            CanonTy::Unit => "unit".to_owned(),
            CanonTy::Never => "never".to_owned(),
            CanonTy::Array(el, len) => format!("arr_{}_{len}", el.mangle(interner)),
            CanonTy::GrowArray(el) => format!("garr_{}", el.mangle(interner)),
            CanonTy::Slice(el, false) => format!("slice_{}", el.mangle(interner)),
            CanonTy::Slice(el, true) => format!("mslice_{}", el.mangle(interner)),
            CanonTy::RawPtr(el, false) => format!("cptr_{}", el.mangle(interner)),
            CanonTy::RawPtr(el, true) => format!("mptr_{}", el.mangle(interner)),
            CanonTy::Error => "err".to_owned(),
        }
    }
}

pub fn monomorphize(src: &Ast, interner: &mut Interner, diags: &mut DiagSink) -> MonoResult {
    let mut gen_structs: HashMap<Symbol, usize> = HashMap::new();
    let mut gen_enums: HashMap<Symbol, usize> = HashMap::new();
    let mut gen_fns: HashMap<Symbol, usize> = HashMap::new();
    let mut gen_impls: HashMap<Symbol, Vec<usize>> = HashMap::new();

    for (i, sd) in src.structs.iter().enumerate() {
        if !sd.type_params.is_empty() {
            gen_structs.insert(sd.name, i);
        }
    }
    for (i, ed) in src.enums.iter().enumerate() {
        if !ed.type_params.is_empty() {
            gen_enums.insert(ed.name, i);
        }
    }
    for (i, fd) in src.fns.iter().enumerate() {
        if !fd.type_params.is_empty() {
            gen_fns.insert(fd.name, i);
        }
    }
    for (i, imp) in src.impls.iter().enumerate() {
        if !imp.type_params.is_empty() {
            gen_impls.entry(imp.target).or_default().push(i);
        }
    }

    // Fast path: if there are zero generic items and zero generic uses, skip copying.
    let any_gen = !gen_structs.is_empty()
        || !gen_enums.is_empty()
        || !gen_fns.is_empty()
        || !gen_impls.is_empty();
    let any_gen_use = any_gen
        || src.types.iter().any(|t| matches!(t.kind, TypeAstKind::GenericApp { .. }))
        || src.exprs.iter().any(|e| match &e.kind {
            ExprKind::GenericRef { .. } => true,
            ExprKind::Call { type_args, .. } => !type_args.is_empty(),
            ExprKind::StructLit { type_args, .. } => !type_args.is_empty(),
            _ => false,
        });

    if !any_gen_use {
        let mut out = Ast {
            imports: Vec::new(),
            link_libs: src.link_libs.clone(),
            file_link_libs: src.file_link_libs.clone(),
            module_aliases: src.module_aliases.clone(),
            module_imports: src.module_imports.clone(),
            type_aliases: src.type_aliases.clone(),
            consts: src.consts.clone(),
            structs: src.structs.clone(),
            enums: src.enums.clone(),
            impls: src.impls.clone(),
            fns: src.fns.clone(),
            blocks: src.blocks.clone(),
            stmts: src.stmts.clone(),
            exprs: src.exprs.clone(),
            types: src.types.clone(),
        };
        let _ = &mut out;
        return MonoResult {
            ast: out,
            enum_base_names: HashMap::new(),
            mono_types: HashSet::new(),
            raw_requests: 0,
            unique_insts: 0,
        };
    }

    let mut m = Mono {
        src,
        out: Ast::default(),
        interner,
        diags,
        gen_structs,
        gen_enums,
        gen_fns,
        gen_impls,
        inst_types: HashSet::new(),
        inst_fns: HashSet::new(),
        enum_base_names: HashMap::new(),
        locals: Vec::new(),
        inst_span: None,
        param_span_stack: Vec::new(),
        raw_requests: 0,
        unique_insts: 0,
    };

    let empty_env: HashMap<Symbol, CanonTy> = HashMap::new();

    // Seed with all non-generic items (including type aliases and consts!).
    for ta in &src.type_aliases {
        let ty = m.rewrite_type(ta.ty, &empty_env, 0);
        m.out.type_aliases.push(TypeAliasDecl {
            is_pub: ta.is_pub,
            name: ta.name,
            ty,
            span: ta.span,
        });
    }
    for c in &src.consts {
        let ty = c.ty.map(|t| m.rewrite_type(t, &empty_env, 0));
        let init = m.rewrite_expr(c.init, &empty_env, 0);
        m.out.consts.push(ConstDecl {
            is_pub: c.is_pub,
            ty,
            name: c.name,
            width_override: c.width_override,
            init,
            span: c.span,
        });
    }
    for sd in &src.structs {
        if sd.type_params.is_empty() {
            let fields = sd
                .fields
                .iter()
                .map(|f| FieldDecl {
                    is_pub: f.is_pub,
                    name: f.name,
                    ty: m.rewrite_type(f.ty, &empty_env, 0),
                    width_override: f.width_override,
                    default: f.default.map(|e| m.rewrite_expr(e, &empty_env, 0)),
                    span: f.span,
                })
                .collect();
            let methods = sd
                .methods
                .iter()
                .map(|fd| m.rewrite_fn(fd, fd.name, &empty_env, 0))
                .collect();
            m.out.structs.push(StructDecl {
                is_pub: sd.is_pub,
                repr: sd.repr,
                unsafe_send: sd.unsafe_send,
                name: sd.name,
                type_params: Vec::new(),
                interfaces: sd.interfaces.clone(),
                fields,
                methods,
                span: sd.span,
            });
        }
    }
    for ed in &src.enums {
        if ed.type_params.is_empty() {
            let variants = ed
                .variants
                .iter()
                .map(|v| VariantDecl {
                    name: v.name,
                    fields: v.fields.iter().map(|&ft| m.rewrite_type(ft, &empty_env, 0)).collect(),
                    span: v.span,
                })
                .collect();
            m.out.enums.push(EnumDecl {
                is_pub: ed.is_pub,
                name: ed.name,
                type_params: Vec::new(),
                variants,
                span: ed.span,
            });
        }
    }
    for imp in &src.impls {
        if imp.type_params.is_empty() {
            let methods = imp
                .methods
                .iter()
                .map(|fd| m.rewrite_fn(fd, fd.name, &empty_env, 0))
                .collect();
            m.out.impls.push(ImplDecl {
                type_params: Vec::new(),
                target: imp.target,
                target_args: Vec::new(),
                methods,
                span: imp.span,
            });
        }
    }
    for fd in &src.fns {
        if fd.type_params.is_empty() {
            let rewritten = m.rewrite_fn(fd, fd.name, &empty_env, 0);
            m.out.fns.push(rewritten);
        }
    }

    m.out.module_aliases = src.module_aliases.clone();
    m.out.module_imports = src.module_imports.clone();
    let mono_types = m.inst_types;
    MonoResult {
        ast: m.out,
        enum_base_names: m.enum_base_names,
        mono_types,
        raw_requests: m.raw_requests,
        unique_insts: m.unique_insts,
    }
}

struct Mono<'a> {
    src: &'a Ast,
    out: Ast,
    interner: &'a mut Interner,
    diags: &'a mut DiagSink,
    gen_structs: HashMap<Symbol, usize>,
    gen_enums: HashMap<Symbol, usize>,
    gen_fns: HashMap<Symbol, usize>,
    gen_impls: HashMap<Symbol, Vec<usize>>,
    inst_types: HashSet<Symbol>,
    inst_fns: HashSet<Symbol>,
    enum_base_names: HashMap<Symbol, Symbol>,
    locals: Vec<HashMap<Symbol, CanonTy>>,
    inst_span: Option<Span>,
    param_span_stack: Vec<HashMap<Symbol, Span>>,
    raw_requests: u64,
    unique_insts: u64,
}

impl<'a> Mono<'a> {
    fn to_canon(&mut self, tid: TypeAstId, env: &HashMap<Symbol, CanonTy>) -> CanonTy {
        let t = self.src.types[tid.0 as usize].clone();
        match t.kind {
            TypeAstKind::Named(sym) => env.get(&sym).cloned().unwrap_or(CanonTy::Named(sym)),
            TypeAstKind::GenericApp { name, args } => {
                let cargs = args.into_iter().map(|a| self.to_canon(a, env)).collect();
                CanonTy::Generic(name, cargs)
            }
            TypeAstKind::Unit => CanonTy::Unit,
            TypeAstKind::Never => CanonTy::Never,
            TypeAstKind::Array { elem, len } => CanonTy::Array(Box::new(self.to_canon(elem, env)), len),
            TypeAstKind::GrowArray { elem } => CanonTy::GrowArray(Box::new(self.to_canon(elem, env))),
            TypeAstKind::Slice { elem, mutable } => CanonTy::Slice(Box::new(self.to_canon(elem, env)), mutable),
            TypeAstKind::RawPtr { mutable, inner } => CanonTy::RawPtr(Box::new(self.to_canon(inner, env)), mutable),
            TypeAstKind::Error => CanonTy::Error,
        }
    }

    fn emit_canon_type(&mut self, c: &CanonTy, span: Span, depth: u32) -> TypeAstId {
        match c {
            CanonTy::Named(s) => self.out.add_type(TypeAstKind::Named(*s), span),
            CanonTy::Generic(name, args) => {
                let mangled = self.request_type(*name, args, span, depth);
                self.out.add_type(TypeAstKind::Named(mangled), span)
            }
            CanonTy::Unit => self.out.add_type(TypeAstKind::Unit, span),
            CanonTy::Never => self.out.add_type(TypeAstKind::Never, span),
            CanonTy::Array(el, len) => {
                let inner = self.emit_canon_type(el, span, depth);
                self.out.add_type(TypeAstKind::Array { elem: inner, len: *len }, span)
            }
            CanonTy::GrowArray(el) => {
                if let Some(grow_sym) = self.interner.lookup("$Grow") {
                    if self.gen_structs.contains_key(&grow_sym) {
                        let mangled = self.request_type(grow_sym, std::slice::from_ref(el), span, depth);
                        return self.out.add_type(TypeAstKind::Named(mangled), span);
                    }
                }
                let inner = self.emit_canon_type(el, span, depth);
                self.out.add_type(TypeAstKind::GrowArray { elem: inner }, span)
            }
            CanonTy::Slice(el, mutable) => {
                let inner = self.emit_canon_type(el, span, depth);
                self.out.add_type(TypeAstKind::Slice { elem: inner, mutable: *mutable }, span)
            }
            CanonTy::RawPtr(el, mutable) => {
                let inner = self.emit_canon_type(el, span, depth);
                self.out.add_type(TypeAstKind::RawPtr { mutable: *mutable, inner }, span)
            }
            CanonTy::Error => self.out.add_type(TypeAstKind::Error, span),
        }
    }

    fn type_uses_env(&self, tid: TypeAstId, env: &HashMap<Symbol, CanonTy>) -> bool {
        if env.is_empty() {
            return false;
        }
        match &self.src.types[tid.0 as usize].kind {
            TypeAstKind::Named(sym) => env.contains_key(sym),
            TypeAstKind::GenericApp { args, .. } => args.iter().any(|&a| self.type_uses_env(a, env)),
            TypeAstKind::Array { elem, .. }
            | TypeAstKind::GrowArray { elem }
            | TypeAstKind::Slice { elem, .. }
            | TypeAstKind::RawPtr { inner: elem, .. } => self.type_uses_env(*elem, env),
            TypeAstKind::Unit | TypeAstKind::Never | TypeAstKind::Error => false,
        }
    }

    fn rewrite_type(&mut self, tid: TypeAstId, env: &HashMap<Symbol, CanonTy>, depth: u32) -> TypeAstId {
        let node = self.src.types[tid.0 as usize].clone();
        let orig_span = node.span;
        if let TypeAstKind::GenericApp { name, args } = node.kind {
            let cargs: Vec<CanonTy> = args.iter().map(|&a| self.to_canon(a, env)).collect();
            let arg_spans: Vec<Span> = args
                .iter()
                .map(|&a| {
                    let a_node = &self.src.types[a.0 as usize];
                    if let TypeAstKind::Named(tp) = a_node.kind {
                        if env.contains_key(&tp) {
                            return self
                                .param_span_stack
                                .last()
                                .and_then(|m| m.get(&tp).copied())
                                .or(self.inst_span)
                                .unwrap_or(a_node.span);
                        }
                    }
                    if self.type_uses_env(a, env) {
                        self.inst_span.unwrap_or(a_node.span)
                    } else {
                        a_node.span
                    }
                })
                .collect();
            let req_span = if args.iter().any(|&a| self.type_uses_env(a, env)) {
                self.inst_span.unwrap_or(orig_span)
            } else {
                orig_span
            };
            let mangled = self.request_type_with_spans(name, &cargs, &arg_spans, req_span, depth);
            return self.out.add_type(TypeAstKind::Named(mangled), orig_span);
        }
        let span = if let TypeAstKind::Named(tp) = node.kind {
            if env.contains_key(&tp) {
                self.param_span_stack
                    .last()
                    .and_then(|m| m.get(&tp).copied())
                    .or(self.inst_span)
                    .unwrap_or(orig_span)
            } else {
                orig_span
            }
        } else if self.type_uses_env(tid, env) {
            self.inst_span.unwrap_or(orig_span)
        } else {
            orig_span
        };
        let canon = self.to_canon(tid, env);
        self.emit_canon_type(&canon, span, depth)
    }

    fn request_type(&mut self, name: Symbol, args: &[CanonTy], span: Span, depth: u32) -> Symbol {
        self.request_type_with_spans(name, args, &[], span, depth)
    }

    fn request_type_with_spans(
        &mut self,
        name: Symbol,
        args: &[CanonTy],
        arg_spans: &[Span],
        span: Span,
        depth: u32,
    ) -> Symbol {
        self.raw_requests += 1;
        let mname_str = CanonTy::Generic(name, args.to_vec()).mangle(self.interner);
        let mangled = self.interner.intern(&mname_str);
        if self.inst_types.contains(&mangled) {
            return mangled;
        }
        if depth >= MAX_MONO_DEPTH {
            self.diags.error(
                "E0275",
                format!("monomorphization recursion limit ({MAX_MONO_DEPTH}) exceeded instantiating '{mname_str}'"),
                span,
            );
            return mangled;
        }

        if let Some(&s_idx) = self.gen_structs.get(&name) {
            let sd = self.src.structs[s_idx].clone();
            if args.len() != sd.type_params.len() {
                self.diags.error(
                    "E0107",
                    format!(
                        "struct '{}' expects {} generic argument(s), found {}",
                        self.interner.get(name),
                        sd.type_params.len(),
                        args.len()
                    ),
                    span,
                );
                return mangled;
            }
            self.inst_types.insert(mangled);
            self.unique_insts += 1;
            let mut sub_env = HashMap::new();
            let mut sub_spans = HashMap::new();
            for (i, (&tp, ca)) in sd.type_params.iter().zip(args.iter()).enumerate() {
                sub_env.insert(tp, ca.clone());
                if let Some(&sp) = arg_spans.get(i) {
                    sub_spans.insert(tp, sp);
                }
            }
            let prev_inst_span = self.inst_span.replace(span);
            self.param_span_stack.push(sub_spans);
            let fields = sd
                .fields
                .iter()
                .map(|f| FieldDecl {
                    is_pub: f.is_pub,
                    name: f.name,
                    ty: self.rewrite_type(f.ty, &sub_env, depth + 1),
                    width_override: f.width_override,
                    default: f.default.map(|e| self.rewrite_expr(e, &sub_env, depth + 1)),
                    span: f.span,
                })
                .collect();
            let methods = sd
                .methods
                .iter()
                .map(|fd| {
                    let mut m = self.rewrite_fn(fd, fd.name, &sub_env, depth + 1);
                    if self.interner.get(fd.name) != "drop" {
                        m.is_mono_instance = true;
                    }
                    m
                })
                .collect();
            self.out.structs.push(StructDecl {
                is_pub: sd.is_pub,
                repr: sd.repr,
                unsafe_send: sd.unsafe_send,
                name: mangled,
                type_params: Vec::new(),
                interfaces: sd.interfaces.clone(),
                fields,
                methods,
                span: sd.span,
            });
            self.instantiate_impls(name, mangled, args, depth + 1);
            self.param_span_stack.pop();
            self.inst_span = prev_inst_span;
            if self.interner.get(name) == "$Grow" {
                for helper in ["$empty", "$length", "$get", "$set", "$push"] {
                    if let Some(hsym) = self.interner.lookup(helper) {
                        if self.gen_fns.contains_key(&hsym) {
                            let _ = self.request_fn(hsym, args, span, depth + 1);
                        }
                    }
                }
            }
            return mangled;
        }

        if let Some(&e_idx) = self.gen_enums.get(&name) {
            let ed = self.src.enums[e_idx].clone();
            if args.len() != ed.type_params.len() {
                self.diags.error(
                    "E0107",
                    format!(
                        "enum '{}' expects {} generic argument(s), found {}",
                        self.interner.get(name),
                        ed.type_params.len(),
                        args.len()
                    ),
                    span,
                );
                return mangled;
            }
            self.inst_types.insert(mangled);
            self.unique_insts += 1;
            self.enum_base_names.insert(mangled, name);
            let mut sub_env = HashMap::new();
            let mut sub_spans = HashMap::new();
            for (i, (&tp, ca)) in ed.type_params.iter().zip(args.iter()).enumerate() {
                sub_env.insert(tp, ca.clone());
                if let Some(&sp) = arg_spans.get(i) {
                    sub_spans.insert(tp, sp);
                }
            }
            let prev_inst_span = self.inst_span.replace(span);
            self.param_span_stack.push(sub_spans);
            let variants = ed
                .variants
                .iter()
                .map(|v| VariantDecl {
                    name: v.name,
                    fields: v.fields.iter().map(|&ft| self.rewrite_type(ft, &sub_env, depth + 1)).collect(),
                    span: v.span,
                })
                .collect();
            self.out.enums.push(EnumDecl {
                is_pub: ed.is_pub,
                name: mangled,
                type_params: Vec::new(),
                variants,
                span: ed.span,
            });
            self.instantiate_impls(name, mangled, args, depth + 1);
            self.param_span_stack.pop();
            self.inst_span = prev_inst_span;
            if self.interner.get(name) == "$Grow" {
                for helper in ["$empty", "$length", "$get", "$set", "$push"] {
                    if let Some(hsym) = self.interner.lookup(helper) {
                        if self.gen_fns.contains_key(&hsym) {
                            let _ = self.request_fn(hsym, args, span, depth + 1);
                        }
                    }
                }
            }
            return mangled;
        }

        self.diags.error(
            "E0107",
            format!("type '{}' does not take generic arguments", self.interner.get(name)),
            span,
        );
        mangled
    }

    fn instantiate_impls(&mut self, base: Symbol, mangled: Symbol, args: &[CanonTy], depth: u32) {
        let Some(impl_indices) = self.gen_impls.get(&base).cloned() else {
            return;
        };
        for idx in impl_indices {
            let imp = self.src.impls[idx].clone();
            if imp.target_args.len() != args.len() {
                continue;
            }
            let mut sub_env = HashMap::new();
            for (&ta_id, ca) in imp.target_args.iter().zip(args.iter()) {
                if let TypeAstKind::Named(tp) = self.src.types[ta_id.0 as usize].kind {
                    sub_env.insert(tp, ca.clone());
                }
            }
            let methods = imp
                .methods
                .iter()
                .map(|fd| {
                    let mut m = self.rewrite_fn(fd, fd.name, &sub_env, depth);
                    if self.interner.get(fd.name) != "drop" {
                        m.is_mono_instance = true;
                    }
                    m
                })
                .collect();
            self.out.impls.push(ImplDecl {
                type_params: Vec::new(),
                target: mangled,
                target_args: Vec::new(),
                methods,
                span: imp.span,
            });
        }
    }

    fn request_fn(&mut self, name: Symbol, args: &[CanonTy], span: Span, depth: u32) -> Symbol {
        let raw_name = self.interner.get(name);
        if matches!(
            raw_name,
            "size_of" | "align_of" | "needs_drop" | "is_copy" | "is_send"
                | "drop_in_place" | "ptr_read"
                | "slice_from_raw_parts" | "mut_slice_from_raw_parts"
        ) {
            return name;
        }
        self.raw_requests += 1;
        let mname_str = CanonTy::Generic(name, args.to_vec()).mangle(self.interner);
        let mangled = self.interner.intern(&mname_str);
        if self.inst_fns.contains(&mangled) {
            return mangled;
        }
        if depth >= MAX_MONO_DEPTH {
            self.diags.error(
                "E0275",
                format!("monomorphization recursion limit ({MAX_MONO_DEPTH}) exceeded instantiating '{mname_str}'"),
                span,
            );
            return mangled;
        }
        let Some(&f_idx) = self.gen_fns.get(&name) else {
            self.diags.error(
                "E0107",
                format!("function '{}' does not take generic arguments", self.interner.get(name)),
                span,
            );
            return name;
        };
        let fd = self.src.fns[f_idx].clone();
        if args.len() != fd.type_params.len() {
            self.diags.error(
                "E0107",
                format!(
                    "function '{}' expects {} generic argument(s), found {}",
                    self.interner.get(name),
                    fd.type_params.len(),
                    args.len()
                ),
                span,
            );
            return mangled;
        }
        self.inst_fns.insert(mangled);
        self.unique_insts += 1;
        let mut sub_env = HashMap::new();
        for (&tp, ca) in fd.type_params.iter().zip(args.iter()) {
            sub_env.insert(tp, ca.clone());
        }
        let prev_inst_span = self.inst_span.replace(span);
        let concrete = self.rewrite_fn(&fd, mangled, &sub_env, depth + 1);
        self.inst_span = prev_inst_span;
        self.out.fns.push(concrete);
        mangled
    }

    fn lookup_local_canon(&self, sym: Symbol) -> Option<CanonTy> {
        for sc in self.locals.iter().rev() {
            if let Some(c) = sc.get(&sym) {
                return Some(c.clone());
            }
        }
        None
    }

    fn canonicalize_named(&self, sym: Symbol) -> CanonTy {
        let s = self.interner.get(sym);
        match s {
            "int" => CanonTy::Named(self.interner.lookup("i32").unwrap_or(sym)),
            "uint" => CanonTy::Named(self.interner.lookup("u32").unwrap_or(sym)),
            "float" => CanonTy::Named(self.interner.lookup("f64").unwrap_or(sym)),
            "str" => CanonTy::Named(self.interner.lookup("$Str").unwrap_or(sym)),
            _ => CanonTy::Named(sym),
        }
    }

    fn apply_width_canon(&self, base: CanonTy, width_override: Option<Symbol>) -> CanonTy {
        if let Some(ov) = width_override {
            CanonTy::Named(ov)
        } else {
            base
        }
    }

    fn infer_expr_canon(&mut self, eid: ExprId, env: &HashMap<Symbol, CanonTy>) -> Option<CanonTy> {
        let e = self.src.exprs[eid.0 as usize].clone();
        match e.kind {
            ExprKind::IntLit(_, suf) => {
                let s = suf.unwrap_or_else(|| self.interner.intern("i32"));
                Some(CanonTy::Named(s))
            }
            ExprKind::FloatLit(_, suf) => {
                let s = suf.unwrap_or_else(|| self.interner.intern("f64"));
                Some(CanonTy::Named(s))
            }
            ExprKind::BoolLit(_) => Some(CanonTy::Named(self.interner.intern("bool"))),
            ExprKind::CharLit(_) => Some(CanonTy::Named(self.interner.intern("char"))),
            ExprKind::StrLit(_) | ExprKind::InterpStr(_) => {
                let sym = self.interner.lookup("$Str").unwrap_or_else(|| self.interner.intern("str"));
                Some(CanonTy::Named(sym))
            }
            ExprKind::UnitLit => Some(CanonTy::Unit),
            ExprKind::Ident(sym) => self.lookup_local_canon(sym),
            ExprKind::Cast { ty, .. } => Some(self.to_canon(ty, env)),
            ExprKind::StructLit { name, type_args, .. } => {
                if type_args.is_empty() {
                    Some(CanonTy::Named(name))
                } else {
                    let cargs = type_args.iter().map(|&t| self.to_canon(t, env)).collect();
                    Some(CanonTy::Generic(name, cargs))
                }
            }
            ExprKind::ArrayLit(els) => {
                let first = els.first().and_then(|&x| self.infer_expr_canon(x, env))?;
                Some(CanonTy::Array(Box::new(first), els.len() as u64))
            }
            ExprKind::ArrayRepeat { value, len } => {
                let et = self.infer_expr_canon(value, env)?;
                Some(CanonTy::Array(Box::new(et), len))
            }
            ExprKind::Unary { op: UnaryOp::Not, .. } => Some(CanonTy::Named(self.interner.intern("bool"))),
            ExprKind::Unary { expr, .. } => self.infer_expr_canon(expr, env),
            ExprKind::Try(inner) => self.infer_expr_canon(inner, env),
            ExprKind::Binary { op, lhs, .. } => match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or => {
                    Some(CanonTy::Named(self.interner.intern("bool")))
                }
                _ => self.infer_expr_canon(lhs, env),
            },
            ExprKind::Call { callee, .. } => {
                let ret_tid = self.src.fns.iter().find(|f| f.name == callee && f.type_params.is_empty()).and_then(|f| f.ret);
                ret_tid.map(|r| self.to_canon(r, env))
            }
            _ => None,
        }
    }

    fn unify_canon(&self, pat: &CanonTy, val: &CanonTy, tparams: &[Symbol], out: &mut HashMap<Symbol, CanonTy>) {
        match pat {
            CanonTy::Named(tp) if tparams.contains(tp) => {
                let norm = match val {
                    CanonTy::Named(s) => self.canonicalize_named(*s),
                    other => other.clone(),
                };
                out.entry(*tp).or_insert(norm);
            }
            CanonTy::Array(p_el, p_len) => {
                if let CanonTy::Array(v_el, v_len) = val {
                    if p_len == v_len {
                        self.unify_canon(p_el, v_el, tparams, out);
                    }
                }
            }
            CanonTy::GrowArray(p_el) => {
                if let CanonTy::GrowArray(v_el) = val {
                    self.unify_canon(p_el, v_el, tparams, out);
                }
            }
            CanonTy::Slice(p_el, p_m) => {
                if let CanonTy::Slice(v_el, v_m) = val {
                    if p_m == v_m {
                        self.unify_canon(p_el, v_el, tparams, out);
                    }
                }
            }
            CanonTy::RawPtr(p_el, p_m) => {
                if let CanonTy::RawPtr(v_el, v_m) = val {
                    if p_m == v_m {
                        self.unify_canon(p_el, v_el, tparams, out);
                    }
                }
            }
            CanonTy::Generic(pn, pa) => {
                if let CanonTy::Generic(vn, va) = val {
                    if pn == vn && pa.len() == va.len() {
                        for (p, v) in pa.iter().zip(va.iter()) {
                            self.unify_canon(p, v, tparams, out);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn rewrite_fn(&mut self, fd: &FnDecl, new_name: Symbol, env: &HashMap<Symbol, CanonTy>, depth: u32) -> FnDecl {
        let mut fn_scope = HashMap::new();
        for p in &fd.params {
            let pc = self.to_canon(p.ty, env);
            fn_scope.insert(p.name, pc);
        }
        self.locals.push(fn_scope);
        let params = fd
            .params
            .iter()
            .map(|p| ParamAst {
                mode: p.mode,
                name: p.name,
                ty: self.rewrite_type(p.ty, env, depth),
                span: p.span,
            })
            .collect();
        let ret = fd.ret.map(|r| self.rewrite_type(r, env, depth));
        let body = fd.body.map(|b| self.rewrite_block(b, env, depth));
        self.locals.pop();
        let mut is_mono_inst = fd.is_mono_instance;
        if matches!(self.interner.get(fd.name), "$empty" | "$length" | "$get" | "$set" | "$push") {
            is_mono_inst = true;
        }
        FnDecl {
            is_pub: fd.is_pub,
            is_extern_c: fd.is_extern_c,
            no_mangle: fd.no_mangle,
            name: new_name,
            type_params: Vec::new(),
            params,
            ret,
            body,
            is_mono_instance: is_mono_inst,
            span: fd.span,
        }
    }

    fn rewrite_block(&mut self, bid: BlockId, env: &HashMap<Symbol, CanonTy>, depth: u32) -> BlockId {
        let b = self.src.blocks[bid.0 as usize].clone();
        self.locals.push(HashMap::new());
        let stmts = b.stmts.into_iter().map(|s| self.rewrite_stmt(s, env, depth)).collect();
        let tail = b.tail.map(|e| self.rewrite_expr(e, env, depth));
        self.locals.pop();
        self.out.add_block(BlockAst { stmts, tail, span: b.span })
    }

    fn rewrite_stmt(&mut self, sid: StmtId, env: &HashMap<Symbol, CanonTy>, depth: u32) -> StmtId {
        let s = self.src.stmts[sid.0 as usize].clone();
        let kind = match s.kind {
            StmtKind::VarDecl { is_const, ty, name, width_override, init } => {
                let c_ty = ty.map(|t| {
                    let base = self.to_canon(t, env);
                    self.apply_width_canon(base, width_override)
                }).or_else(|| init.and_then(|e| self.infer_expr_canon(e, env)));
                if let (Some(c), Some(sc)) = (c_ty, self.locals.last_mut()) {
                    sc.insert(name, c);
                }
                StmtKind::VarDecl {
                    is_const,
                    ty: ty.map(|t| self.rewrite_type(t, env, depth)),
                    name,
                    width_override,
                    init: init.map(|e| self.rewrite_expr(e, env, depth)),
                }
            }
            StmtKind::IncDec { target, fields, index, is_inc } => StmtKind::IncDec {
                target,
                fields,
                index: index.map(|e| self.rewrite_expr(e, env, depth)),
                is_inc,
            },
            StmtKind::Const { name, ty, init } => StmtKind::Const {
                name,
                ty: ty.map(|t| self.rewrite_type(t, env, depth)),
                init: self.rewrite_expr(init, env, depth),
            },
            StmtKind::Assign { target, ty, fields, index, op, value } => {
                if fields.is_empty() && index.is_none() && op == AssignOp::Assign {
                    let c_ty = ty.map(|t| self.to_canon(t, env)).or_else(|| self.infer_expr_canon(value, env));
                    if let (Some(c), Some(sc)) = (c_ty, self.locals.last_mut()) {
                        sc.entry(target).or_insert(c);
                    }
                }
                StmtKind::Assign {
                    target,
                    ty: ty.map(|t| self.rewrite_type(t, env, depth)),
                    fields,
                    index: index.map(|e| self.rewrite_expr(e, env, depth)),
                    op,
                    value: self.rewrite_expr(value, env, depth),
                }
            }
            StmtKind::DerefAssign { ptr, op, value } => StmtKind::DerefAssign {
                ptr: self.rewrite_expr(ptr, env, depth),
                op,
                value: self.rewrite_expr(value, env, depth),
            },
            StmtKind::Expr(e) => StmtKind::Expr(self.rewrite_expr(e, env, depth)),
            StmtKind::Return(eo) => StmtKind::Return(eo.map(|e| self.rewrite_expr(e, env, depth))),
            StmtKind::Break => StmtKind::Break,
            StmtKind::Continue => StmtKind::Continue,
        };
        self.out.add_stmt(kind, s.span)
    }

    fn rewrite_expr(&mut self, eid: ExprId, env: &HashMap<Symbol, CanonTy>, depth: u32) -> ExprId {
        let e = self.src.exprs[eid.0 as usize].clone();
        let sp = e.span;
        let kind = match e.kind {
            ExprKind::IntLit(v, s) => ExprKind::IntLit(v, s),
            ExprKind::FloatLit(v, s) => ExprKind::FloatLit(v, s),
            ExprKind::BoolLit(b) => ExprKind::BoolLit(b),
            ExprKind::CharLit(c) => ExprKind::CharLit(c),
            ExprKind::StrLit(s) => ExprKind::StrLit(s),
            ExprKind::InterpStr(parts) => ExprKind::InterpStr(
                parts
                    .into_iter()
                    .map(|p| match p {
                        InterpPart::Lit(bytes) => InterpPart::Lit(bytes),
                        InterpPart::Expr(e) => InterpPart::Expr(self.rewrite_expr(e, env, depth)),
                    })
                    .collect(),
            ),
            ExprKind::MapLit(pairs) => ExprKind::MapLit(
                pairs
                    .into_iter()
                    .map(|(k, v)| (self.rewrite_expr(k, env, depth), self.rewrite_expr(v, env, depth)))
                    .collect(),
            ),
            ExprKind::UnitLit => ExprKind::UnitLit,
            ExprKind::Ident(s) => ExprKind::Ident(s),
            ExprKind::GenericRef { name, type_args } => {
                let cargs: Vec<CanonTy> = type_args.iter().map(|&t| self.to_canon(t, env)).collect();
                let mangled = self.request_type(name, &cargs, sp, depth);
                ExprKind::Ident(mangled)
            }
            ExprKind::StructLit { name, type_args, fields } => {
                let final_name = if !type_args.is_empty() {
                    let cargs: Vec<CanonTy> = type_args.iter().map(|&t| self.to_canon(t, env)).collect();
                    self.request_type(name, &cargs, sp, depth)
                } else if let Some(&s_idx) = self.gen_structs.get(&name) {
                    let sd = self.src.structs[s_idx].clone();
                    let mut inferred = HashMap::new();
                    for fi in &fields {
                        if let Some(fd) = sd.fields.iter().find(|f| f.name == fi.name) {
                            let pat = self.to_canon(fd.ty, &HashMap::new());
                            if let Some(val_c) = self.infer_expr_canon(fi.expr, env) {
                                self.unify_canon(&pat, &val_c, &sd.type_params, &mut inferred);
                            }
                        }
                    }
                    if sd.type_params.iter().all(|tp| inferred.contains_key(tp)) {
                        let cargs: Vec<CanonTy> = sd.type_params.iter().map(|tp| inferred[tp].clone()).collect();
                        self.request_type(name, &cargs, sp, depth)
                    } else {
                        name
                    }
                } else {
                    name
                };
                let fields = fields
                    .into_iter()
                    .map(|f| FieldInit {
                        name: f.name,
                        expr: self.rewrite_expr(f.expr, env, depth),
                        span: f.span,
                    })
                    .collect();
                ExprKind::StructLit { name: final_name, type_args: Vec::new(), fields }
            }
            ExprKind::Field { base, field } => ExprKind::Field {
                base: self.rewrite_expr(base, env, depth),
                field,
            },
            ExprKind::ArrayLit(els) => ExprKind::ArrayLit(els.into_iter().map(|x| self.rewrite_expr(x, env, depth)).collect()),
            ExprKind::ArrayRepeat { value, len } => ExprKind::ArrayRepeat {
                value: self.rewrite_expr(value, env, depth),
                len,
            },
            ExprKind::Index { base, index } => ExprKind::Index {
                base: self.rewrite_expr(base, env, depth),
                index: self.rewrite_expr(index, env, depth),
            },
            ExprKind::MethodCall { receiver, method, args } => ExprKind::MethodCall {
                receiver: self.rewrite_expr(receiver, env, depth),
                method,
                args: args
                    .into_iter()
                    .map(|a| CallArg {
                        is_move: a.is_move,
                        expr: self.rewrite_expr(a.expr, env, depth),
                        span: a.span,
                    })
                    .collect(),
            },
            ExprKind::Unary { op, expr } => ExprKind::Unary {
                op,
                expr: self.rewrite_expr(expr, env, depth),
            },
            ExprKind::Try(expr) => ExprKind::Try(self.rewrite_expr(expr, env, depth)),
            ExprKind::Binary { op, lhs, rhs } => ExprKind::Binary {
                op,
                lhs: self.rewrite_expr(lhs, env, depth),
                rhs: self.rewrite_expr(rhs, env, depth),
            },
            ExprKind::Cast { expr, ty } => ExprKind::Cast {
                expr: self.rewrite_expr(expr, env, depth),
                ty: self.rewrite_type(ty, env, depth),
            },
            ExprKind::Call { callee, type_args, args } => {
                let raw_name = self.interner.get(callee).to_owned();
                let is_layout_builtin = matches!(
                    raw_name.as_str(),
                    "size_of" | "align_of" | "needs_drop" | "is_copy" | "is_send"
                        | "drop_in_place" | "ptr_read"
                        | "slice_from_raw_parts" | "mut_slice_from_raw_parts"
                );
                let (final_callee, final_targs) = if !type_args.is_empty() {
                    if is_layout_builtin {
                        let rewritten: Vec<TypeAstId> = type_args.iter().map(|&t| self.rewrite_type(t, env, depth)).collect();
                        (callee, rewritten)
                    } else {
                        let cargs: Vec<CanonTy> = type_args.iter().map(|&t| self.to_canon(t, env)).collect();
                        (self.request_fn(callee, &cargs, sp, depth), Vec::new())
                    }
                } else if let Some(&f_idx) = self.gen_fns.get(&callee) {
                    let fd = self.src.fns[f_idx].clone();
                    let mut inferred = HashMap::new();
                    for (p, a) in fd.params.iter().zip(args.iter()) {
                        let pat = self.to_canon(p.ty, &HashMap::new());
                        if let Some(val_c) = self.infer_expr_canon(a.expr, env) {
                            self.unify_canon(&pat, &val_c, &fd.type_params, &mut inferred);
                        }
                    }
                    if fd.type_params.iter().all(|tp| inferred.contains_key(tp)) {
                        let cargs: Vec<CanonTy> = fd.type_params.iter().map(|tp| inferred[tp].clone()).collect();
                        (self.request_fn(callee, &cargs, sp, depth), Vec::new())
                    } else {
                        self.diags.error(
                            "E0282",
                            format!("cannot infer generic type arguments for '{}'; specify `{}::[...]`", raw_name, raw_name),
                            sp,
                        );
                        (callee, Vec::new())
                    }
                } else {
                    (callee, Vec::new())
                };
                let args = args
                    .into_iter()
                    .map(|a| CallArg {
                        is_move: a.is_move,
                        expr: self.rewrite_expr(a.expr, env, depth),
                        span: a.span,
                    })
                    .collect();
                ExprKind::Call { callee: final_callee, type_args: final_targs, args }
            }
            ExprKind::If { cond, then_block, else_block } => ExprKind::If {
                cond: self.rewrite_expr(cond, env, depth),
                then_block: self.rewrite_block(then_block, env, depth),
                else_block: else_block.map(|b| self.rewrite_block(b, env, depth)),
            },
            ExprKind::Match { scrutinee, arms } => ExprKind::Match {
                scrutinee: self.rewrite_expr(scrutinee, env, depth),
                arms: arms
                    .into_iter()
                    .map(|arm| {
                        let pat = match arm.pat {
                            PatternAst::Variant { enum_name, type_args, variant, bindings } => {
                                let final_enum = if !type_args.is_empty() {
                                    let cargs: Vec<CanonTy> = type_args.iter().map(|&t| self.to_canon(t, env)).collect();
                                    self.request_type(enum_name, &cargs, arm.span, depth)
                                } else {
                                    enum_name
                                };
                                PatternAst::Variant { enum_name: final_enum, type_args: Vec::new(), variant, bindings }
                            }
                            other => other,
                        };
                        MatchArmAst {
                            pat,
                            body: self.rewrite_block(arm.body, env, depth),
                            span: arm.span,
                        }
                    })
                    .collect(),
            },
            ExprKind::While { cond, body } => ExprKind::While {
                cond: self.rewrite_expr(cond, env, depth),
                body: self.rewrite_block(body, env, depth),
            },
            ExprKind::Loop { body } => ExprKind::Loop {
                body: self.rewrite_block(body, env, depth),
            },
            ExprKind::ForRange { var, start, end, inclusive, body } => ExprKind::ForRange {
                var,
                start: self.rewrite_expr(start, env, depth),
                end: self.rewrite_expr(end, env, depth),
                inclusive,
                body: self.rewrite_block(body, env, depth),
            },
            ExprKind::For { var, spec, body } => {
                let spec = match spec {
                    ForSpecAst::Single(e) => ForSpecAst::Single(self.rewrite_expr(e, env, depth)),
                    ForSpecAst::CountStep { end, step } => ForSpecAst::CountStep {
                        end: self.rewrite_expr(end, env, depth),
                        step: ForStepAst {
                            var: step.var,
                            kind: match step.kind {
                                ForStepKind::Inc => ForStepKind::Inc,
                                ForStepKind::Dec => ForStepKind::Dec,
                                ForStepKind::Add(e) => ForStepKind::Add(self.rewrite_expr(e, env, depth)),
                                ForStepKind::Sub(e) => ForStepKind::Sub(self.rewrite_expr(e, env, depth)),
                            },
                            span: step.span,
                        },
                    },
                    ForSpecAst::RangeStep { start, end, step } => ForSpecAst::RangeStep {
                        start: self.rewrite_expr(start, env, depth),
                        end: self.rewrite_expr(end, env, depth),
                        step: ForStepAst {
                            var: step.var,
                            kind: match step.kind {
                                ForStepKind::Inc => ForStepKind::Inc,
                                ForStepKind::Dec => ForStepKind::Dec,
                                ForStepKind::Add(e) => ForStepKind::Add(self.rewrite_expr(e, env, depth)),
                                ForStepKind::Sub(e) => ForStepKind::Sub(self.rewrite_expr(e, env, depth)),
                            },
                            span: step.span,
                        },
                    },
                };
                ExprKind::For { var, spec, body: self.rewrite_block(body, env, depth) }
            }
            ExprKind::Unsafe { body } => ExprKind::Unsafe {
                body: self.rewrite_block(body, env, depth),
            },
            ExprKind::Block(b) => ExprKind::Block(self.rewrite_block(b, env, depth)),
            ExprKind::Error => ExprKind::Error,
        };
        self.out.add_expr(kind, sp)
    }
}
