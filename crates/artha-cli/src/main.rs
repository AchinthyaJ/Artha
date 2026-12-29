#![deny(unsafe_code)]

use artha_driver::timings::Timings;
use artha_driver::{CompileOptions, OptLevel, SanitizeFlags};
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "arthac 0.2.0 (LLVM 23.1.5 C API backend)\n\
             Usage: arthac <file.artha> [-o <out>] [--opt=dev|lean|o2|o3] [--target-cpu=<cpu>] [--target=<triple>]\n\
                           [--sanitize=address|undefined|thread] [--cgu=<n>] [--verify-ir] [--emit-air] [--emit-llvm] [--timings] [--timings-json] [--run] [--verbose-errors]\n\
                    arthac --smoke-llvm [--timings|--timings-json]\n\
                    arthac --version"
        );
        return;
    }

    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut opt = OptLevel::Dev;
    let mut target_cpu = "x86-64".to_owned();
    let mut target_triple: Option<String> = None;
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
                println!("arthac 0.2.0 (llvm-23.1.5-c-api)");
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
                target_cpu = s["--target-cpu=".len()..].to_owned();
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
                println!("smoke ok: emitted {len} byte ELF64 object via libLLVM-23.so");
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
    let output = output.unwrap_or_else(|| input.with_extension(""));
    let opts = CompileOptions {
        input,
        output,
        opt,
        target_cpu,
        target_triple,
        verify_ir,
        emit_air,
        emit_llvm,
        emit_obj,
        timings: want_timings,
        timings_json: want_json,
        verbose_errors,
    };

    match artha_driver::compile_file_with_sanitize(&opts, sanitize, &mut timings) {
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
