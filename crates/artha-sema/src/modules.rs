//! Module-scoped symbol tables, selective imports, aliases, and ambiguity
//! detection (`E0659` / `E0603` / `E0432`, Phase G).

use crate::{ConstVal, EnumId, FnSig, StructId, TypeId};
use artha_syntax::ast::Ast;
use artha_syntax::{DiagSink, FileId, Interner, Span, Symbol};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
pub enum Lookup<T> {
    Found(T),
    Private(#[allow(dead_code)] FileId),
    Ambiguous(Vec<FileId>),
    Missing,
}

#[derive(Default)]
pub struct ModuleEnv {
    pub local_structs: HashMap<(FileId, Symbol), StructId>,
    pub local_enums: HashMap<(FileId, Symbol), EnumId>,
    pub local_fns: HashMap<(FileId, Symbol), FnSig>,
    pub local_consts: HashMap<(FileId, Symbol), (TypeId, ConstVal)>,
    pub local_aliases: HashMap<(FileId, Symbol), TypeId>,

    pub pub_structs: HashMap<(FileId, Symbol), StructId>,
    pub pub_enums: HashMap<(FileId, Symbol), EnumId>,
    pub pub_fns: HashMap<(FileId, Symbol), FnSig>,
    pub pub_consts: HashMap<(FileId, Symbol), (TypeId, ConstVal)>,
    pub pub_aliases: HashMap<(FileId, Symbol), TypeId>,

    /// Canonical-deduplicated monomorphized types (`Option__i64`, `Vec__Track`, etc.).
    pub mono_structs: HashMap<Symbol, StructId>,
    pub mono_enums: HashMap<Symbol, EnumId>,

    /// Bare imports per file (`import a.b`), preserving deterministic order.
    pub bare_imports: HashMap<FileId, Vec<FileId>>,
    /// Selective imports per `(importer_file, local_name)` -> `[(target_file, orig_name)]`.
    pub selective_imports: HashMap<(FileId, Symbol), Vec<(FileId, Symbol)>>,
    /// Module aliases per `(importer_file, alias_sym)` -> `target_file`.
    pub aliases: HashMap<(FileId, Symbol), FileId>,
    /// Embedded prelude files (`<prelude/*>`) visible to all modules for internal helpers.
    pub prelude_files: Vec<FileId>,
    pub prelude_set: HashSet<FileId>,
    /// Global `extern "C"` dedup table by symbol name.
    pub extern_fns: HashMap<Symbol, FnSig>,
    pub extern_files: HashMap<Symbol, HashSet<FileId>>,
}

impl ModuleEnv {
    pub fn from_ast(ast: &Ast) -> Self {
        let mut env = ModuleEnv::default();
        for &(src_file, alias_sym, target_file) in &ast.module_aliases {
            env.aliases.insert((src_file, alias_sym), target_file);
        }
        for &(src_file, target_file, ref items_opt, _) in &ast.module_imports {
            match items_opt {
                None => {
                    let list = env.bare_imports.entry(src_file).or_default();
                    if !list.contains(&target_file) {
                        list.push(target_file);
                    }
                }
                Some(items) => {
                    for &(orig, local_opt) in items {
                        let local = local_opt.unwrap_or(orig);
                        let entry = env.selective_imports.entry((src_file, local)).or_default();
                        if !entry.contains(&(target_file, orig)) {
                            entry.push((target_file, orig));
                        }
                    }
                }
            }
        }
        env
    }

    pub fn add_prelude_file(&mut self, file: FileId) {
        if self.prelude_set.insert(file) {
            self.prelude_files.push(file);
        }
    }

    pub fn is_prelude(&self, file: FileId) -> bool {
        self.prelude_set.contains(&file)
    }

    /// Validates all selective imports eagerly (`E0603` if private, `E0432` if missing).
    pub fn validate_selective_imports(
        &self,
        ast: &Ast,
        interner: &Interner,
        diags: &mut DiagSink,
    ) {
        for &(src_file, target_file, ref items_opt, sp) in &ast.module_imports {
            let Some(items) = items_opt else { continue; };
            for &(orig, _local_opt) in items {
                let name = interner.get(orig);
                let is_pub_any = self.pub_fns.contains_key(&(target_file, orig))
                    || self.pub_structs.contains_key(&(target_file, orig))
                    || self.pub_enums.contains_key(&(target_file, orig))
                    || self.pub_consts.contains_key(&(target_file, orig))
                    || self.pub_aliases.contains_key(&(target_file, orig));
                if is_pub_any {
                    continue;
                }
                let is_priv_any = self.local_fns.contains_key(&(target_file, orig))
                    || self.local_structs.contains_key(&(target_file, orig))
                    || self.local_enums.contains_key(&(target_file, orig))
                    || self.local_consts.contains_key(&(target_file, orig))
                    || self.local_aliases.contains_key(&(target_file, orig));
                if is_priv_any && target_file != src_file {
                    diags.error("E0603", format!("imported item '{name}' is private"), sp);
                } else if !is_priv_any {
                    diags.error("E0432", format!("cannot find '{name}' in imported module"), sp);
                }
            }
        }
    }

    pub fn lookup_struct(&self, file: FileId, sym: Symbol) -> Lookup<StructId> {
        match lookup_generic(
            self,
            file,
            sym,
            &self.local_structs,
            &self.pub_structs,
            |&id| id,
        ) {
            Lookup::Missing => self
                .mono_structs
                .get(&sym)
                .copied()
                .map_or(Lookup::Missing, Lookup::Found),
            other => other,
        }
    }

    pub fn lookup_enum(&self, file: FileId, sym: Symbol) -> Lookup<EnumId> {
        match lookup_generic(
            self,
            file,
            sym,
            &self.local_enums,
            &self.pub_enums,
            |&id| id,
        ) {
            Lookup::Missing => self
                .mono_enums
                .get(&sym)
                .copied()
                .map_or(Lookup::Missing, Lookup::Found),
            other => other,
        }
    }

    pub fn lookup_alias(&self, file: FileId, sym: Symbol) -> Lookup<TypeId> {
        lookup_generic(
            self,
            file,
            sym,
            &self.local_aliases,
            &self.pub_aliases,
            |&id| id,
        )
    }

    pub fn lookup_const(&self, file: FileId, sym: Symbol) -> Lookup<(TypeId, ConstVal)> {
        if let Some(v) = self.local_consts.get(&(file, sym)) {
            return Lookup::Found(v.clone());
        }
        if let Some(sels) = self.selective_imports.get(&(file, sym)) {
            let mut found: Vec<(FileId, (TypeId, ConstVal))> = Vec::new();
            let mut priv_file = None;
            for &(tf, orig) in sels {
                if let Some(v) = self.pub_consts.get(&(tf, orig)) {
                    if !found.iter().any(|(f, _)| *f == tf) {
                        found.push((tf, v.clone()));
                    }
                } else if self.local_consts.contains_key(&(tf, orig)) {
                    priv_file = Some(tf);
                }
            }
            if found.len() == 1 {
                return Lookup::Found(found.into_iter().next().unwrap().1);
            }
            if found.len() > 1 {
                return Lookup::Ambiguous(found.into_iter().map(|(f, _)| f).collect());
            }
            if let Some(pf) = priv_file {
                return Lookup::Private(pf);
            }
        }
        if let Some(targets) = self.bare_imports.get(&file) {
            let mut found: Vec<(FileId, (TypeId, ConstVal))> = Vec::new();
            let mut priv_file = None;
            for &tf in targets {
                if let Some(v) = self.pub_consts.get(&(tf, sym)) {
                    if !found.iter().any(|(f, _)| *f == tf) {
                        found.push((tf, v.clone()));
                    }
                } else if self.local_consts.contains_key(&(tf, sym)) {
                    priv_file = Some(tf);
                }
            }
            if found.len() == 1 {
                return Lookup::Found(found.into_iter().next().unwrap().1);
            }
            if found.len() > 1 {
                return Lookup::Ambiguous(found.into_iter().map(|(f, _)| f).collect());
            }
            if let Some(pf) = priv_file {
                return Lookup::Private(pf);
            }
        }
        Lookup::Missing
    }

    pub fn lookup_fn(&self, file: FileId, sym: Symbol) -> Lookup<FnSig> {
        if let Some(sig) = self.local_fns.get(&(file, sym)) {
            return Lookup::Found(sig.clone());
        }
        if let Some(sels) = self.selective_imports.get(&(file, sym)) {
            let mut found: Vec<(FileId, FnSig)> = Vec::new();
            let mut priv_file = None;
            for &(tf, orig) in sels {
                if let Some(sig) = self.pub_fns.get(&(tf, orig)) {
                    if !found.iter().any(|(_, s)| s.id == sig.id) {
                        found.push((tf, sig.clone()));
                    }
                } else if self.local_fns.contains_key(&(tf, orig)) {
                    priv_file = Some(tf);
                }
            }
            if found.len() == 1 {
                return Lookup::Found(found.into_iter().next().unwrap().1);
            }
            if found.len() > 1 {
                return Lookup::Ambiguous(found.into_iter().map(|(f, _)| f).collect());
            }
            if let Some(pf) = priv_file {
                return Lookup::Private(pf);
            }
        }
        if let Some(targets) = self.bare_imports.get(&file) {
            let mut found: Vec<(FileId, FnSig)> = Vec::new();
            let mut priv_file = None;
            for &tf in targets {
                if let Some(sig) = self.pub_fns.get(&(tf, sym)) {
                    if !found.iter().any(|(_, s)| s.id == sig.id) {
                        found.push((tf, sig.clone()));
                    }
                } else if self.local_fns.contains_key(&(tf, sym)) {
                    priv_file = Some(tf);
                }
            }
            if found.len() == 1 {
                return Lookup::Found(found.into_iter().next().unwrap().1);
            }
            if found.len() > 1 {
                return Lookup::Ambiguous(found.into_iter().map(|(f, _)| f).collect());
            }
            if let Some(pf) = priv_file {
                return Lookup::Private(pf);
            }
        }
        // Internal embedded prelude helpers (`$literal`, `$write`, `$input`, `$empty__*`, etc.).
        for &pf in &self.prelude_files {
            if let Some(sig) = self.local_fns.get(&(pf, sym)) {
                return Lookup::Found(sig.clone());
            }
        }
        // Deduplicated `extern "C"` declarations visible to the declaring file or its importers.
        if let Some(sig) = self.extern_fns.get(&sym) {
            if let Some(decl_files) = self.extern_files.get(&sym) {
                if decl_files.contains(&file)
                    || self.bare_imports.get(&file).is_some_and(|ts| ts.iter().any(|t| decl_files.contains(t)))
                    || self.is_prelude(file)
                {
                    return Lookup::Found(sig.clone());
                }
            }
        }
        Lookup::Missing
    }

    /// Qualified lookup via module alias (`alias.fn`).
    pub fn lookup_alias_fn(&self, target_file: FileId, sym: Symbol) -> Lookup<FnSig> {
        if let Some(sig) = self.pub_fns.get(&(target_file, sym)) {
            return Lookup::Found(sig.clone());
        }
        if self.local_fns.contains_key(&(target_file, sym)) {
            return Lookup::Private(target_file);
        }
        Lookup::Missing
    }

    /// Qualified lookup via module alias (`alias.CONST`).
    pub fn lookup_alias_const(&self, target_file: FileId, sym: Symbol) -> Lookup<(TypeId, ConstVal)> {
        if let Some(v) = self.pub_consts.get(&(target_file, sym)) {
            return Lookup::Found(v.clone());
        }
        if self.local_consts.contains_key(&(target_file, sym)) {
            return Lookup::Private(target_file);
        }
        Lookup::Missing
    }

    /// Returns true if a prelude helper or visible fn exists with this name.
    pub fn has_fn(&self, file: FileId, sym: Symbol) -> bool {
        !matches!(self.lookup_fn(file, sym), Lookup::Missing)
    }
}

fn lookup_generic<T: Copy + Eq>(
    env: &ModuleEnv,
    file: FileId,
    sym: Symbol,
    local: &HashMap<(FileId, Symbol), T>,
    public: &HashMap<(FileId, Symbol), T>,
    id_of: impl Fn(&T) -> T,
) -> Lookup<T> {
    if let Some(v) = local.get(&(file, sym)) {
        return Lookup::Found(id_of(v));
    }
    if let Some(sels) = env.selective_imports.get(&(file, sym)) {
        let mut found: Vec<(FileId, T)> = Vec::new();
        let mut priv_file = None;
        for &(tf, orig) in sels {
            if let Some(v) = public.get(&(tf, orig)) {
                let id = id_of(v);
                if !found.iter().any(|(_, existing)| *existing == id) {
                    found.push((tf, id));
                }
            } else if local.contains_key(&(tf, orig)) {
                priv_file = Some(tf);
            }
        }
        if found.len() == 1 {
            return Lookup::Found(found[0].1);
        }
        if found.len() > 1 {
            return Lookup::Ambiguous(found.into_iter().map(|(f, _)| f).collect());
        }
        if let Some(pf) = priv_file {
            return Lookup::Private(pf);
        }
    }
    if let Some(targets) = env.bare_imports.get(&file) {
        let mut found: Vec<(FileId, T)> = Vec::new();
        let mut priv_file = None;
        for &tf in targets {
            if let Some(v) = public.get(&(tf, sym)) {
                let id = id_of(v);
                if !found.iter().any(|(_, existing)| *existing == id) {
                    found.push((tf, id));
                }
            } else if local.contains_key(&(tf, sym)) {
                priv_file = Some(tf);
            }
        }
        if found.len() == 1 {
            return Lookup::Found(found[0].1);
        }
        if found.len() > 1 {
            return Lookup::Ambiguous(found.into_iter().map(|(f, _)| f).collect());
        }
        if let Some(pf) = priv_file {
            return Lookup::Private(pf);
        }
    }
    // Internal prelude structs (`$Str`, `$Grow__*`) are available across all modules.
    for &pf in &env.prelude_files {
        if let Some(v) = local.get(&(pf, sym)) {
            return Lookup::Found(id_of(v));
        }
    }
    Lookup::Missing
}

pub fn report_lookup_err(
    diags: &mut DiagSink,
    kind: &str,
    name: &str,
    sp: Span,
    res: &Lookup<impl std::fmt::Debug>,
) {
    match res {
        Lookup::Private(_) => {
            diags.error("E0603", format!("{kind} '{name}' is private"), sp);
        }
        Lookup::Ambiguous(files) => {
            diags.error(
                "E0659",
                format!(
                    "ambiguous {kind} '{name}': imported from {} modules; use a module alias (`import mod as m`) or selective import",
                    files.len()
                ),
                sp,
            );
        }
        Lookup::Missing => {
            diags.error("E0425", format!("cannot find {kind} '{name}'"), sp);
        }
        Lookup::Found(_) => {}
    }
}
