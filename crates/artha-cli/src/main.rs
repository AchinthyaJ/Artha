#![deny(unsafe_code)]

use artha_driver::timings::Timings;
use artha_driver::{platform, CompileOptions, HostSpec, OptLevel, SanitizeFlags, TargetSpec};
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "arthac {} (LLVM {} C API backend)\n\
             Usage: arthac <file.artha> [-o <out>] [--opt=dev|lean|o2|o3] [--target=<triple>] [--target-cpu=<cpu>]\n\
                           [--sanitize=address|undefined|thread] [--cgu=<n>] [--no-cache] [--verify-ir] [--emit-air] [--emit-llvm] [--emit-obj] [--timings] [--timings-json] [--run] [--verbose-errors]\n\
                    arthac --smoke-llvm [--timings|--timings-json]\n\
                    arthac --version",
            env!("CARGO_PKG_VERSION"),
            artha_driver::llvm_version()
        );
        return;
    }

    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut opt = OptLevel::Dev;
    let mut target_triple: Option<String> = None;
    let mut target_cpu: Option<String> = None;
    let mut verify_ir = false;
    let mut emit_air = false;
    let mut emit_llvm = false;
    let mut emit_obj = false;
    let mut want_timings = false;
    let mut want_json = false;
    let mut run_after = false;
    let mut smoke_llvm = false;
    let mut verbose_errors = false;
    let mut sanitize = SanitizeFlags::default();

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--version" | "-V" => {
                let host = HostSpec::detect()
                    .map(|h| h.triple)
                    .unwrap_or("unknown");
                println!(
                    "arthac {} (host: {host}, llvm-{}-c-api)",
                    env!("CARGO_PKG_VERSION"),
                    artha_driver::llvm_version()
                );
                return;
            }
            "--smoke-llvm" => smoke_llvm = true,
            "--verify-ir" => verify_ir = true,
            "--emit-air" => emit_air = true,
            "--emit-llvm" => emit_llvm = true,
            "--emit-obj" => emit_obj = true,
            "--timings" => want_timings = true,
            "--timings-json" => want_json = true,
            "--run" => run_after = true,
            "--verbose-errors" => verbose_errors = true,
            "--no-cache" => std::env::set_var("ARTHA_NO_CACHE", "1"),
            "-o" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: missing path after -o");
                    std::process::exit(2);
                }
                output = Some(PathBuf::from(&args[i]));
            }
            s if s.starts_with("--opt=") => {
                opt = match &s["--opt=".len()..] {
                    "dev" | "0" | "o0" => OptLevel::Dev,
                    "lean" => OptLevel::Lean,
                    "o2" | "2" => OptLevel::ReleaseO2,
                    "o3" | "3" | "release" => OptLevel::ReleaseO3,
                    other => {
                        eprintln!("error: unknown --opt value '{other}'");
                        std::process::exit(2);
                    }
                };
            }
            s if s.starts_with("--target=") => {
                target_triple = Some(s["--target=".len()..].to_owned());
            }
            s if s.starts_with("--target-cpu=") => {
                target_cpu = Some(s["--target-cpu=".len()..].to_owned());
            }
            s if s.starts_with("--sanitize=") => {
                for item in s["--sanitize=".len()..].split(',') {
                    match item.trim() {
                        "address" | "asan" => sanitize.address = true,
                        "undefined" | "ubsan" => sanitize.undefined = true,
                        "thread" | "tsan" => sanitize.thread = true,
                        other => {
                            eprintln!("error: unknown --sanitize value '{other}' (expected address, undefined, or thread)");
                            std::process::exit(2);
                        }
                    }
                }
            }
            s if s.starts_with("--cgu=") => {
                match s["--cgu=".len()..].parse::<usize>() {
                    Ok(n) => std::env::set_var("ARTHA_CGU", n.to_string()),
                    Err(_) => {
                        eprintln!("error: invalid --cgu value '{s}'");
                        std::process::exit(2);
                    }
                }
            }
            s if s.starts_with('-') => {
                eprintln!("error: unknown flag '{s}'");
                std::process::exit(2);
            }
            s => {
                if input.is_some() {
                    eprintln!("error: multiple input files not yet supported");
                    std::process::exit(2);
                }
                input = Some(PathBuf::from(s));
            }
        }
        i += 1;
    }

    let mut timings = Timings::start();
    if smoke_llvm {
        match artha_driver::run_llvm_smoke(&mut timings) {
            Ok(len) => {
                println!(
                    "smoke ok: emitted {len} byte object via LLVM {} C API",
                    artha_driver::llvm_version()
                );
                emit_timings(&timings, want_timings, want_json);
            }
            Err(err) => {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    let Some(input) = input else {
        eprintln!("error: missing input .artha file");
        std::process::exit(2);
    };
    let resolved_target = match target_triple.as_deref() {
        Some(triple) => TargetSpec::from_triple(triple),
        None => HostSpec::detect().and_then(|h| h.default_target()),
    };
    let output = match output {
        Some(p) => p,
        None => match &resolved_target {
            Ok(t) => platform::default_output_path(&input, t, emit_obj),
            Err(_) => input.with_extension(""),
        },
    };
    let cpu = target_cpu.unwrap_or_else(|| {
        resolved_target
            .as_ref()
            .map(|t| t.cpu.clone())
            .unwrap_or_else(|_| "x86-64".to_owned())
    });
    let opts = CompileOptions {
        input,
        output,
        opt,
        target_cpu: cpu,
        verify_ir,
        emit_air,
        emit_llvm,
        emit_obj,
        timings: want_timings,
        timings_json: want_json,
        verbose_errors,
    };

    match artha_driver::compile_file_with_target(&opts, target_triple.as_deref(), sanitize, &mut timings) {
        Ok(res) => {
            if let Some(air) = res.air_text {
                eprintln!("=== AIR ===\n{air}");
            }
            if let Some(ir) = res.llvm_ir_text {
                eprintln!("=== LLVM IR ===\n{ir}");
            }
            emit_timings(&timings, want_timings, want_json);
            if run_after {
                // A bare filename searches PATH (e.g. /usr/bin/test). Always
                // run the binary we just linked, even for "arthac test.artha --run".
                let executable = PathBuf::from(".").join(&res.binary_path);
                match Command::new(executable).status() {
                    Ok(st) => std::process::exit(st.code().unwrap_or(1)),
                    Err(e) => {
                        eprintln!("error: failed to run '{}': {e}", res.binary_path.display());
                        std::process::exit(1);
                    }
                }
            }
        }
        Err(err) => {
            eprint!("{err}");
            std::process::exit(1);
        }
    }
}

fn emit_timings(timings: &Timings, table: bool, json: bool) {
    if json {
        eprintln!("{}", timings.format_jsonl());
    } else if table {
        eprint!("{}", timings.format_table());
    }
}
