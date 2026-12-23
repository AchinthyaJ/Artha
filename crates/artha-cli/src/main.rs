#![deny(unsafe_code)]

use artha_driver::timings::Timings;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "arthac 0.2.0-dev (LLVM 23.1.5 C API backend)\n\
             Usage: arthac [--version] [--smoke-llvm] [--timings] [--timings-json] <file.artha> [-o <out>]"
        );
        return;
    }

    let want_timings = args.iter().any(|a| a == "--timings");
    let want_json = args.iter().any(|a| a == "--timings-json");

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("arthac 0.2.0-dev (llvm-23.1.5-c-api)");
        return;
    }

    if args.iter().any(|a| a == "--smoke-llvm") {
        let mut t = Timings::start();
        match artha_driver::run_llvm_smoke(&mut t) {
            Ok(len) => {
                println!("smoke ok: emitted {len} byte ELF64 object via libLLVM-23.so");
                if want_json {
                    eprintln!("{}", t.format_jsonl());
                } else if want_timings {
                    eprint!("{}", t.format_table());
                }
            }
            Err(err) => {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    eprintln!("error: full compilation pipeline not yet wired (use --smoke-llvm for Step 1 check)");
    std::process::exit(2);
}
