#![deny(unsafe_code)]

//! Compiler driver orchestrating all 12 pipeline stages, Day-1 `--timings`,
//! backend invocation, and ELF64 linking (`mold` -> `ld.lld` -> `ld`).

pub mod cache;
pub mod timings;

pub use artha_cg_llvm::SanitizeFlags;
use artha_cg_llvm::LlvmBackend;
pub use artha_ir::OptLevel;
use artha_ir::TargetSpec;
use artha_syntax::{DiagSink, Interner, SourceMap};
use std::path::{Path, PathBuf};
use std::process::Command;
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
    let bytes = timings
        .measure("llvm_smoke_elf", LlvmBackend::smoke_test_elf)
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
    if sanitize.address && sanitize.thread {
        return Err(
            "error: cannot combine --sanitize=address and --sanitize=thread (incompatible shadow memory)\n".to_owned(),
        );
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

    // Stage 10 & 11: LLVM 23 passes + parallel multi-CGU ELF64 .o codegen
    let mut target = TargetSpec::host_x86_64_linux();
    target.cpu = opts.target_cpu.clone();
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
                    let p = cache::cgu_obj_path(&key)?;
                    cache::load_valid_elf_obj(&p)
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
                    if let Some(p) = cache::cgu_obj_path(&key) {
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

    // Stage 12: Link ELF64 executable (`mold` -> `ld.lld` -> `ld`)
    let mut obj_paths = Vec::with_capacity(obj_buffers.len());
    for (ci, buf) in obj_buffers.iter().enumerate() {
        let p = temp_obj_path(&opts.output, ci);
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

    let mut native_hits = 0usize;
    let mut native_misses = 0usize;
    let link_res = timings.measure("12_link", || {
        link_executable(
            &obj_paths,
            &opts.output,
            sanitize,
            &link_libs,
            &stdlib_roots,
            &mut native_hits,
            &mut native_misses,
        )
    });
    timings.counters.native_cache_hits = native_hits;
    timings.counters.native_cache_misses = native_misses;
    for p in &obj_paths {
        let _ = std::fs::remove_file(p);
    }
    link_res?;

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

fn temp_obj_path(out: &Path, idx: usize) -> PathBuf {
    let mut p = out.as_os_str().to_os_string();
    p.push(format!(".artha.cgu{idx}.tmp.o"));
    PathBuf::from(p)
}

fn resolve_native_shim(stdlib_roots: &[PathBuf], name: &str) -> Option<PathBuf> {
    let candidates = [
        format!("native/{name}.c"),
        format!("native/{name}_linux.c"),
    ];
    for root in stdlib_roots {
        for rel in &candidates {
            let p = root.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn link_executable(
    objs: &[PathBuf],
    out: &Path,
    sanitize: SanitizeFlags,
    link_libs: &[artha_syntax::ast::LinkLib],
    stdlib_roots: &[PathBuf],
    native_cache_hits: &mut usize,
    native_cache_misses: &mut usize,
) -> Result<(), String> {
    let linkers = ["-fuse-ld=mold", "-fuse-ld=lld", ""];
    let mut san_list: Vec<&str> = Vec::new();
    if sanitize.address {
        san_list.push("address");
    }
    if sanitize.undefined {
        san_list.push("undefined");
    }
    if sanitize.thread {
        san_list.push("thread");
    }
    let san_flag = (!san_list.is_empty()).then(|| format!("-fsanitize={}", san_list.join(",")));

    // Compile any requested native C shims (content-addressed cached across builds).
    let mut native_objs: Vec<PathBuf> = Vec::new();
    let mut temp_native_objs: Vec<PathBuf> = Vec::new();
    let mut sys_libs: Vec<&str> = Vec::new();
    let use_cache = cache::cache_enabled();
    for lib in link_libs {
        match lib {
            artha_syntax::ast::LinkLib::System(name) => {
                if !sys_libs.contains(&name.as_str()) {
                    sys_libs.push(name.as_str());
                }
            }
            artha_syntax::ast::LinkLib::Native(name) => {
                let Some(src) = resolve_native_shim(stdlib_roots, name) else {
                    for p in &temp_native_objs {
                        let _ = std::fs::remove_file(p);
                    }
                    return Err(format!("error: cannot find native shim '{name}' in stdlib/native/"));
                };
                let src_bytes = std::fs::read(&src).map_err(|e| {
                    format!("error: failed to read native shim '{}': {e}", src.display())
                })?;
                let cached_path = use_cache.then(|| {
                    let key = cache::native_shim_cache_key(
                        name,
                        &src,
                        &src_bytes,
                        san_flag.as_deref(),
                    );
                    cache::native_obj_path(&key)
                }).flatten();
                if let Some(ref cp) = cached_path {
                    if cache::load_valid_elf_obj(cp).is_some() {
                        *native_cache_hits += 1;
                        native_objs.push(cp.clone());
                        continue;
                    }
                }
                *native_cache_misses += 1;
                let mut nobj = out.as_os_str().to_os_string();
                nobj.push(format!(".artha.native.{name}.tmp.o"));
                let nobj_path = PathBuf::from(nobj);
                let mut cc = Command::new("clang");
                cc.args(["-O2", "-fPIC", "-c", "-D_GNU_SOURCE"]);
                if let Some(ref sf) = san_flag {
                    cc.arg(sf);
                }
                if let Some(inc) = src.parent() {
                    cc.arg("-I").arg(inc);
                }
                cc.arg(&src).arg("-o").arg(&nobj_path);
                match cc.output() {
                    Ok(res) if res.status.success() => {
                        if let Some(ref cp) = cached_path {
                            if let Ok(bytes) = std::fs::read(&nobj_path) {
                                if cache::store_atomic(cp, &bytes).is_ok() {
                                    let _ = std::fs::remove_file(&nobj_path);
                                    native_objs.push(cp.clone());
                                    continue;
                                }
                            }
                        }
                        native_objs.push(nobj_path.clone());
                        temp_native_objs.push(nobj_path);
                    }
                    Ok(res) => {
                        for p in &temp_native_objs {
                            let _ = std::fs::remove_file(p);
                        }
                        return Err(format!(
                            "error: failed to compile native shim '{}' ({}): {}",
                            src.display(),
                            res.status,
                            String::from_utf8_lossy(&res.stderr)
                        ));
                    }
                    Err(e) => {
                        for p in &temp_native_objs {
                            let _ = std::fs::remove_file(p);
                        }
                        return Err(format!("failed to invoke clang for native shim: {e}"));
                    }
                }
            }
        }
    }

    let mut last_err = String::new();
    let mut succeeded = false;
    for flag in linkers {
        let mut cmd = Command::new("clang");
        if !flag.is_empty() {
            cmd.arg(flag);
        }
        if let Some(ref sf) = san_flag {
            cmd.arg(sf);
        }
        for obj in objs {
            cmd.arg(obj);
        }
        for obj in &native_objs {
            cmd.arg(obj);
        }
        for lib in &sys_libs {
            cmd.arg(format!("-l{lib}"));
        }
        cmd.arg("-o").arg(out);
        match cmd.output() {
            Ok(res) if res.status.success() => {
                succeeded = true;
                break;
            }
            Ok(res) => {
                last_err = format!(
                    "clang {flag} failed ({}): {}",
                    res.status,
                    String::from_utf8_lossy(&res.stderr)
                );
            }
            Err(e) => {
                last_err = format!("failed to invoke clang: {e}");
                break;
            }
        }
    }
    for p in &temp_native_objs {
        let _ = std::fs::remove_file(p);
    }
    if succeeded {
        Ok(())
    } else {
        Err(last_err)
    }
}
