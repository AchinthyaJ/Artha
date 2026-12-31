#![deny(unsafe_code)]

//! Compiler driver orchestrating all 12 pipeline stages, Day-1 `--timings`,
//! explicit host/target separation, backend invocation, and platform linking.

pub mod cache;
pub mod platform;
pub mod timings;

pub use artha_cg_llvm::{llvm_version, SanitizeFlags};
use artha_cg_llvm::LlvmBackend;
pub use artha_ir::{
    ArtifactConventions, CallingConv, Endianness, HostSpec, ObjectFormat, OptLevel, PointerWidth,
    TargetAbi, TargetArch, TargetCapabilities, TargetError, TargetOs, TargetSpec,
};
use artha_syntax::{DiagSink, Interner, SourceMap};
use std::path::{Path, PathBuf};
use timings::Timings;

#[derive(Clone, Debug)]
pub struct CompileOptions {
    pub input: PathBuf,
    pub output: PathBuf,
    pub opt: OptLevel,
    pub target_cpu: String,
    pub verify_ir: bool,
    pub emit_air: bool,
    pub emit_llvm: bool,
    pub emit_obj: bool,
    pub timings: bool,
    pub timings_json: bool,
    /// ADR-017 §23: show internal `[E0xxx]` diagnostic codes and exact `file:line:col`
    /// locations alongside the human-readable message (`--verbose-errors`). Off by
    /// default so ordinary diagnostics stay plain-English; tests and tooling that
    /// assert on error codes should set this to `true`.
    pub verbose_errors: bool,
}

#[derive(Debug)]
pub struct CompileResult {
    pub binary_path: PathBuf,
    pub air_text: Option<String>,
    pub llvm_ir_text: Option<String>,
}

pub fn run_llvm_smoke(timings: &mut Timings) -> Result<usize, String> {
    let host = HostSpec::detect().map_err(|e| format!("error: {e}\n"))?;
    let target = host.default_target().map_err(|e| format!("error: {e}\n"))?;
    let bytes = timings
        .measure("llvm_smoke_obj", || LlvmBackend::smoke_test_object(&target))
        .map_err(|e| e.message)?;
    timings.counters.object_bytes = bytes.len();
    Ok(bytes.len())
}

pub fn compile_file(opts: &CompileOptions, timings: &mut Timings) -> Result<CompileResult, String> {
    compile_file_with_sanitize(opts, SanitizeFlags::default(), timings)
}

pub fn compile_file_with_sanitize(
    opts: &CompileOptions,
    sanitize: SanitizeFlags,
    timings: &mut Timings,
) -> Result<CompileResult, String> {
    compile_file_with_target(opts, None, sanitize, timings)
}

pub fn compile_file_with_target(
    opts: &CompileOptions,
    target_triple: Option<&str>,
    sanitize: SanitizeFlags,
    timings: &mut Timings,
) -> Result<CompileResult, String> {
    if sanitize.address && sanitize.thread {
        return Err(
            "error: cannot combine --sanitize=address and --sanitize=thread (incompatible shadow memory)\n".to_owned(),
        );
    }
    let host = HostSpec::detect().map_err(|e| format!("error: {e}\n"))?;
    let mut target = match target_triple {
        Some(triple) => TargetSpec::from_triple(triple).map_err(|e| format!("error: {e}\n"))?,
        None => host.default_target().map_err(|e| format!("error: {e}\n"))?,
    };
    if !opts.target_cpu.is_empty() {
        target.cpu = opts.target_cpu.clone();
    }
    target
        .ensure_codegen_supported()
        .map_err(|e| format!("error: {e}\n"))?;
    if !opts.emit_obj {
        target
            .ensure_native_host(&host)
            .map_err(|e| format!("error: {e}\n"))?;
    }
    target
        .ensure_c_abi_supported()
        .map_err(|e| format!("error: {e}\n"))?;
    if sanitize != SanitizeFlags::default() {
        target
            .ensure_sanitize_flags_supported(sanitize.address, sanitize.undefined, sanitize.thread)
            .map_err(|e| format!("error: {e}\n"))?;
    }
    if !opts.emit_obj {
        target
            .ensure_linking_supported(&host)
            .map_err(|e| format!("error: {e}\n"))?;
    }
    // Stage 1-4: Load module graph (root + transitive `import`s), lex, and parse into merged AST
    let mut sources = SourceMap::new();
    let mut diags = DiagSink::new();
    let mut interner = Interner::new();
    let mut visited = std::collections::HashSet::new();
    let mut file_ids = std::collections::HashMap::new();
    let stdlib_roots = discover_stdlib_roots();
    let mut ast = load_module_graph(
        &opts.input,
        &stdlib_roots,
        &mut visited,
        &mut file_ids,
        &mut sources,
        &mut interner,
        &mut diags,
        timings,
        opts.verbose_errors,
    )?;
    timings.measure("4_prelude", || {
        load_prelude(&mut ast, &mut sources, &mut interner, &mut diags)
    })?;
    timings.counters.ast_nodes = ast.node_count();
    if diags.has_errors() {
        return Err(diags.render_with_opts(&sources, opts.verbose_errors, false));
    }

    // Stage 5, 6, 7, 8: Resolve + Typecheck + HIR + MVS checks
    let file_link_libs = std::mem::take(&mut ast.file_link_libs);
    let hir = timings.measure("5_8_sema_hir_mvs", || {
        artha_sema::analyze(&ast, &mut interner, &mut diags)
    });
    timings.counters.hir_nodes = hir.node_count();
    timings.counters.mono_instantiations_raw = hir.mono_raw;
    timings.counters.mono_instantiations_dedup = hir.mono_dedup;
    drop(ast); // free AST memory promptly
    if diags.has_errors() {
        return Err(diags.render_with_opts(&sources, opts.verbose_errors, false));
    }

    // Stage 9: Lower HIR -> AIR + verify
    let mod_name = opts
        .input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("module");
    let air = timings.measure("9_air_lower", || {
        artha_ir::lower_hir_with_overflow(mod_name, &hir, opts.opt, sanitize.undefined)
    });
    timings.counters.air_insts_pre = air.total_insts();
    timings.counters.air_insts_post = air.total_insts();

    if opts.verify_ir || cfg!(debug_assertions) {
        timings.measure("9b_air_verify", || {
            artha_ir::verify::verify_module(&air, &hir.types).map_err(|errs| {
                let mut msg = String::from("internal compiler error: AIR verification failed:\n");
                for e in errs {
                    msg.push_str(&format!("  in {}: {}\n", e.func, e.message));
                }
                msg
            })
        })?;
    }

    let air_text = opts.emit_air.then(|| air.format_text(&hir.types));

    // Stage 10 & 11: LLVM passes + parallel multi-CGU object codegen
    let backend = LlvmBackend::new();
    let requested_cgu = if opts.emit_obj {
        1
    } else {
        std::env::var("ARTHA_CGU")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0)
    };
    let use_cache = cache::cache_enabled() && !opts.emit_llvm;
    let mut cgu_hits = 0usize;
    let mut cgu_misses = 0usize;
    let (obj_buffers, llvm_ir_text) = timings
        .measure("10_11_llvm_codegen", || {
            backend.compile_unit_cgus_cached(
                &air,
                &hir.types,
                &hir.structs,
                &hir.enums,
                &target,
                opts.opt,
                requested_cgu,
                opts.verify_ir,
                opts.emit_llvm,
                sanitize,
                |range, cross| {
                    if !use_cache {
                        return None;
                    }
                    let key = cache::cgu_cache_key(
                        &air,
                        &hir.types,
                        &hir.structs,
                        &hir.enums,
                        &target,
                        opts.opt,
                        sanitize,
                        range,
                        cross,
                    );
                    let p = cache::cgu_obj_path(&key, &target)?;
                    cache::load_valid_obj(&p, &target)
                },
                |range, cross, bytes| {
                    if !use_cache {
                        return;
                    }
                    let key = cache::cgu_cache_key(
                        &air,
                        &hir.types,
                        &hir.structs,
                        &hir.enums,
                        &target,
                        opts.opt,
                        sanitize,
                        range,
                        cross,
                    );
                    if let Some(p) = cache::cgu_obj_path(&key, &target) {
                        let _ = cache::store_atomic(&p, bytes);
                    }
                },
                &mut cgu_hits,
                &mut cgu_misses,
            )
        })
        .map_err(|e| e.message)?;
    timings.counters.cgu_cache_hits = cgu_hits;
    timings.counters.cgu_cache_misses = cgu_misses;
    timings.counters.object_bytes = obj_buffers.iter().map(|b| b.len()).sum();

    if opts.emit_obj {
        std::fs::write(&opts.output, &obj_buffers[0])
            .map_err(|e| format!("failed to write object '{}': {e}", opts.output.display()))?;
        return Ok(CompileResult {
            binary_path: opts.output.clone(),
            air_text,
            llvm_ir_text,
        });
    }

    // Stage 12: Platform-specific linking
    let mut obj_paths = Vec::with_capacity(obj_buffers.len());
    for (ci, buf) in obj_buffers.iter().enumerate() {
        let p = platform::temp_obj_path(&opts.output, &target, ci);
        std::fs::write(&p, buf)
            .map_err(|e| format!("failed to write object '{}': {e}", p.display()))?;
        obj_paths.push(p);
    }
    // Select only the native shims and system libraries whose extern "C" symbols
    // remain reachable in AIR.
    let live_extern_files: std::collections::HashSet<artha_syntax::FileId> = air
        .fns
        .iter()
        .filter(|f| f.is_extern_c)
        .flat_map(|f| hir.extern_files.get(&f.name).into_iter().flatten().copied())
        .collect();
    let mut link_libs: Vec<artha_syntax::ast::LinkLib> = Vec::new();
    for (fid, lib) in &file_link_libs {
        if live_extern_files.contains(fid) && !link_libs.contains(lib) {
            link_libs.push(lib.clone());
        }
    }

    let link_req = platform::LinkRequest {
        objs: &obj_paths,
        out: &opts.output,
        host: &host,
        target: &target,
        sanitize,
        link_libs: &link_libs,
        stdlib_roots: &stdlib_roots,
    };
    let link_res = timings.measure("12_link", || platform::link_executable(&link_req));
    for p in &obj_paths {
        let _ = std::fs::remove_file(p);
    }
    let link_stats = link_res?;
    timings.counters.native_cache_hits = link_stats.native_cache_hits;
    timings.counters.native_cache_misses = link_stats.native_cache_misses;

    if let Ok(meta) = std::fs::metadata(&opts.output) {
        timings.counters.binary_bytes = meta.len() as usize;
    }

    Ok(CompileResult {
        binary_path: opts.output.clone(),
        air_text,
        llvm_ir_text,
    })
}

// Use the normal parser, type checker, ABI and Drop lowering for hosted
// helpers. A freestanding program that does not use them gets no declarations.
fn load_prelude(
    ast: &mut artha_syntax::ast::Ast,
    sources: &mut SourceMap,
    interner: &mut Interner,
    diags: &mut DiagSink,
) -> Result<(), String> {
    use artha_syntax::ast::{ExprKind, TypeAstKind};
    let input = interner.lookup("input").is_some_and(|name| {
        !ast.fns.iter().any(|f| f.name == name)
            && ast.exprs.iter().any(|e| matches!(e.kind, ExprKind::Call { callee, .. } if callee == name))
    });
    let mut output_interp_args = std::collections::HashSet::new();
    for e in &ast.exprs {
        if let ExprKind::Call { callee, args, .. } = &e.kind {
            if interner.get(*callee) == "output" {
                for a in args {
                    output_interp_args.insert(a.expr.0);
                }
            }
        }
    }
    let has_standalone_interp = ast.exprs.iter().enumerate().any(|(idx, e)| {
        matches!(e.kind, ExprKind::InterpStr(_)) && !output_interp_args.contains(&(idx as u32))
    });
    let strings = input
        || has_standalone_interp
        || ast.types.iter().any(|t| matches!(t.kind, TypeAstKind::Named(name) if matches!(interner.get(name), "str" | "char")))
        || ast.exprs.iter().any(|e| matches!(e.kind, ExprKind::CharLit(_)))
        || ast.exprs.iter().any(|e| matches!(e.kind, ExprKind::Call { callee, .. } if matches!(interner.get(callee), "str" | "str_from_raw_utf8" | "is_valid_utf8" | "int" | "uint" | "float" | "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64")));
    let arrays = ast.types.iter().any(|t| matches!(t.kind, TypeAstKind::GrowArray { .. }));
    for (needed, path, src) in [
        (strings, "<prelude/str>", include_str!("prelude/str.artha")),
        (input, "<prelude/input>", include_str!("prelude/input.artha")),
        (arrays, "<prelude/ints>", include_str!("prelude/ints.artha")),
    ] {
        if needed {
            let file = sources.add_source(path.into(), src.into())?;
            let tokens = artha_syntax::lexer::lex(file, src, diags);
            ast.merge_from(artha_syntax::parser::parse_builtin(&tokens, src, interner, diags));
        }
    }
    Ok(())
}

fn discover_stdlib_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(env_dir) = std::env::var_os("ARTHA_STDLIB") {
        roots.push(PathBuf::from(env_dir));
    }
    if let Ok(cwd) = std::env::current_dir() {
        let p = cwd.join("stdlib");
        if p.is_dir() {
            roots.push(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(4) {
            let p = anc.join("stdlib");
            if p.is_dir() && !roots.contains(&p) {
                roots.push(p);
            }
        }
    }
    roots
}

fn resolve_import_path(base_dir: &Path, stdlib_roots: &[PathBuf], parts: &[String]) -> Option<PathBuf> {
    let mut rel = PathBuf::new();
    for part in parts {
        rel.push(part);
    }
    let mut file_rel = rel.clone();
    file_rel.set_extension("artha");
    let mod_rel = rel.join("mod.artha");

    let try_root = |root: &Path| -> Option<PathBuf> {
        let c1 = root.join(&file_rel);
        if c1.is_file() {
            return Some(c1);
        }
        let c2 = root.join(&mod_rel);
        if c2.is_file() {
            return Some(c2);
        }
        None
    };

    if let Some(p) = try_root(base_dir) {
        return Some(p);
    }
    for root in stdlib_roots {
        if let Some(p) = try_root(root) {
            return Some(p);
        }
    }
    None
}

fn load_module_graph(
    path: &Path,
    stdlib_roots: &[PathBuf],
    visited: &mut std::collections::HashSet<PathBuf>,
    file_ids: &mut std::collections::HashMap<PathBuf, artha_syntax::FileId>,
    sources: &mut SourceMap,
    interner: &mut Interner,
    diags: &mut DiagSink,
    timings: &mut Timings,
    verbose: bool,
) -> Result<artha_syntax::ast::Ast, String> {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canon.clone()) {
        return Ok(artha_syntax::ast::Ast::default());
    }

    let file_id = if let Some(&existing) = file_ids.get(&canon) {
        existing
    } else {
        let id = timings.measure("1_source_load", || sources.load_file(&canon))?;
        file_ids.insert(canon.clone(), id);
        id
    };
    let source = sources.file(file_id).source.clone();
    timings.counters.source_bytes += source.len();

    let tokens = timings.measure("2_lex", || {
        artha_syntax::lexer::lex(file_id, &source, diags)
    });
    timings.counters.tokens += tokens.len();

    let mut ast = timings.measure("3_4_parse_ast", || {
        artha_syntax::parser::parse(&tokens, &source, interner, diags)
    });
    if diags.has_errors() {
        return Err(diags.render_with_opts(sources, verbose, false));
    }

    let base_dir = canon.parent().unwrap_or_else(|| Path::new("."));
    let imports = std::mem::take(&mut ast.imports);
    let mut merged = artha_syntax::ast::Ast::default();
    for imp in imports {
        let parts: Vec<String> = imp.path.iter().map(|&s| interner.get(s).to_owned()).collect();
        match resolve_import_path(base_dir, stdlib_roots, &parts) {
            Some(imp_path) => {
                let imp_canon = std::fs::canonicalize(&imp_path).unwrap_or_else(|_| imp_path.clone());
                let imp_file_id = if let Some(&existing) = file_ids.get(&imp_canon) {
                    existing
                } else {
                    let id = timings.measure("1_source_load", || sources.load_file(&imp_canon))?;
                    file_ids.insert(imp_canon.clone(), id);
                    id
                };
                if let Some(alias_sym) = imp.alias {
                    merged.module_aliases.push((file_id, alias_sym, imp_file_id));
                } else {
                    merged.module_imports.push((file_id, imp_file_id, imp.items, imp.span));
                }
                let sub = load_module_graph(
                    &imp_canon,
                    stdlib_roots,
                    visited,
                    file_ids,
                    sources,
                    interner,
                    diags,
                    timings,
                    verbose,
                )?;
                merged.merge_from(sub);
            }
            None => {
                diags.error(
                    "E0030",
                    format!("cannot find imported module '{}'", parts.join(".")),
                    imp.span,
                );
            }
        }
    }
    merged.merge_from(ast);
    Ok(merged)
}
