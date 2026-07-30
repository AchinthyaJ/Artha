use std::fs;
use std::io::{self, Write};
use clap::{Parser, Subcommand};
use artha_core::{VM, run_source_file, run_source_with_vm};

#[derive(Parser)]
#[command(
    name = "artha",
    about = "The Artha Programming Language CLI & Package Manager",
    version = "0.1.0"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Path to an Artha script file (.artha) to run directly
    #[arg(index = 1)]
    file: Option<String>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run an Artha script file (.artha)
    Run {
        /// Path to the script file
        file: String,
    },
    /// Install a package or module
    Install {
        /// Name of the package or module to install
        package: String,
    },
    /// Start the interactive REPL shell
    Repl,
    /// Display the version of Artha
    Version,
}

fn main() {
    let cli = Cli::parse();

    let script_file = match cli.command {
        Some(Commands::Run { file }) => Some(file),
        Some(Commands::Install { package }) => {
            println!("📦 Installing Artha package: {}...", package);
            let pkg_dir = std::path::Path::new("artha_packages");
            let _ = fs::create_dir_all(&pkg_dir);
            
            let target_file = pkg_dir.join(format!("{}.artha", package));
            let placeholder_content = format!(
                "// Package: {}\n// Installed via Artha Package Manager\na.t(\"Package '{}' loaded successfully!\")\n",
                package, package
            );
            if let Err(e) = fs::write(&target_file, placeholder_content) {
                eprintln!("❌ Failed to install package '{}': {}", package, e);
            } else {
                println!("✅ Package '{}' successfully installed into artha_packages/{}.artha!", package, package);
            }
            return;
        }
        Some(Commands::Repl) => {
            run_repl();
            return;
        }
        Some(Commands::Version) => {
            println!("Artha v0.1.0");
            return;
        }
        None => {
            if let Some(f) = cli.file {
                Some(f)
            } else if fs::metadata("main.artha").is_ok() {
                Some("main.artha".to_string())
            } else {
                run_repl();
                return;
            }
        }
    };

    if let Some(file) = script_file {
        match fs::read_to_string(&file) {
            Ok(source) => {
                run_source_file(&source, &file);
            }
            Err(err) => {
                eprintln!("Error reading file '{}': {}", file, err);
                std::process::exit(1);
            }
        }
    }
}

fn run_repl() {
    println!("Artha REPL v0.1.0");
    println!("Type commands or 'exit' / 'quit' to exit.\n");

    let mut vm = VM::default();
    let stdin = io::stdin();

    loop {
        print!("> ");
        if io::stdout().flush().is_err() {
            break;
        }

        let mut input = String::new();
        match stdin.read_line(&mut input) {
            Ok(0) => break, // EOF (Ctrl+D)
            Ok(_) => {
                let trimmed = input.trim();
                if trimmed == "exit" || trimmed == "quit" {
                    break;
                }
                if trimmed.is_empty() {
                    continue;
                }

                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_source_with_vm(trimmed, &mut vm);
                }));
                if res.is_err() {
                    eprintln!("Execution error.");
                }
            }
            Err(err) => {
                eprintln!("Error reading input: {}", err);
                break;
            }
        }
    }
}
