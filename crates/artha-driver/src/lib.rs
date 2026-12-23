#![deny(unsafe_code)]

//! Compiler driver orchestrating all 12 pipeline stages, Day-1 `--timings`,
//! backend invocation, and ELF64 linking (`mold` -> `ld.lld` -> `ld`).

pub mod timings;

use artha_cg_llvm::LlvmBackend;
pub use artha_ir::OptLevel;
use artha_ir::{CodegenBackend, TargetSpec};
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
    // Stage 1: Source management
    let mut sources = SourceMap::new();
    let mut diags = DiagSink::new();
    let file_id = timings.measure("1_source_load", || sources.load_file(&opts.input))?;
    let source = sources.file(file_id).source.clone();
    timings.counters.source_bytes = source.len();

    // Stage 2: Lexing
    let tokens = timings.measure("2_lex", || {
        artha_syntax::lexer::lex(file_id, &source, &mut diags)
    });
    timings.counters.tokens = tokens.len();

    // Stage 3 & 4: Parsing -> AST
    let mut interner = Interner::new();
    let ast = timings.measure("3_4_parse_ast", || {
        artha_syntax::parser::parse(&tokens, &source, &mut interner, &mut diags)
    });
    timings.counters.ast_nodes = ast.node_count();
    if diags.has_errors() {
        return Err(diags.render(&sources));
    }

    // Stage 5, 6, 7, 8: Resolve + Typecheck + HIR + MVS checks
    let mut hir = timings.measure("5_8_sema_hir_mvs", || {
        artha_sema::analyze(&ast, &mut interner, &mut diags)
    });
    timings.counters.hir_nodes = hir.node_count();
    timings.counters.mono_instantiations_raw = hir.mono_raw;
    timings.counters.mono_instantiations_dedup = hir.mono_dedup;
    drop(ast); // free AST memory promptly
    if diags.has_errors() {
        return Err(diags.render(&sources));
    }

    // Stage 9: Lower HIR -> AIR + verify
    let mod_name = opts
        .input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("module");
    let air = timings.measure("9_air_lower", || artha_ir::lower_hir(mod_name, &hir, opts.opt));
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

    // Stage 10 & 11: LLVM 23 passes + ELF64 .o codegen
    let mut target = TargetSpec::host_x86_64_linux();
    target.cpu = opts.target_cpu.clone();
    let backend = LlvmBackend::new();
    let artifact = timings
        .measure("10_11_llvm_codegen", || {
            backend.compile_unit(
                &air,
                &hir.types,
                &hir.structs,
                &hir.enums,
                &mut hir.layouts,
                &target,
                opts.opt,
                opts.verify_ir,
                opts.emit_llvm,
            )
        })
        .map_err(|e| e.message)?;
    timings.counters.object_bytes = artifact.bytes.len();

    if opts.emit_obj {
        std::fs::write(&opts.output, &artifact.bytes)
            .map_err(|e| format!("failed to write object '{}': {e}", opts.output.display()))?;
        return Ok(CompileResult {
            binary_path: opts.output.clone(),
            air_text,
            llvm_ir_text: artifact.llvm_ir_text,
        });
    }

    // Stage 12: Link ELF64 executable (`mold` -> `ld.lld` -> `ld`)
    let obj_path = temp_obj_path(&opts.output);
    std::fs::write(&obj_path, &artifact.bytes)
        .map_err(|e| format!("failed to write object '{}': {e}", obj_path.display()))?;
    let link_res = timings.measure("12_link", || link_executable(&obj_path, &opts.output));
    let _ = std::fs::remove_file(&obj_path);
    link_res?;

    if let Ok(meta) = std::fs::metadata(&opts.output) {
        timings.counters.binary_bytes = meta.len() as usize;
    }

    Ok(CompileResult {
        binary_path: opts.output.clone(),
        air_text,
        llvm_ir_text: artifact.llvm_ir_text,
    })
}

fn temp_obj_path(out: &Path) -> PathBuf {
    let mut p = out.as_os_str().to_os_string();
    p.push(".artha.tmp.o");
    PathBuf::from(p)
}

fn link_executable(obj: &Path, out: &Path) -> Result<(), String> {
    let linkers = ["-fuse-ld=mold", "-fuse-ld=lld", ""];
    let mut last_err = String::new();
    for flag in linkers {
        let mut cmd = Command::new("clang");
        if !flag.is_empty() {
            cmd.arg(flag);
        }
        cmd.arg(obj).arg("-o").arg(out);
        match cmd.output() {
            Ok(res) if res.status.success() => return Ok(()),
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
    Err(last_err)
}
