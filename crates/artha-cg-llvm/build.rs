use std::env;
use std::process::Command;

fn run_llvm_config(llvm_config: &str, args: &[&str]) -> String {
    let out = Command::new(llvm_config)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to run '{llvm_config}': {e}"));
    if !out.status.success() {
        panic!(
            "'{llvm_config} {}' failed ({}): {}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn configure_linux(llvm_config: &str, want_static: bool, static_sys_libs: bool) {
    if want_static {
        let lib_dir = run_llvm_config(&llvm_config, &["--libdir"]);
        println!("cargo:rustc-link-search=native={lib_dir}");

        let libs = run_llvm_config(
            &llvm_config,
            &[
                "--link-static",
                "--libs",
                "core",
                "analysis",
                "passes",
                "target",
                "x86codegen",
                "x86desc",
                "x86info",
            ],
        );
        for tok in libs.split_whitespace() {
            if let Some(name) = tok.strip_prefix("-l") {
                println!("cargo:rustc-link-lib=static={name}");
            }
        }

        let sys_libs = run_llvm_config(&llvm_config, &["--link-static", "--system-libs"]);
        let static_stdcpp = matches!(
            env::var("ARTHA_STATIC_LIBSTDCPP").as_deref(),
            Ok("1") | Ok("true") | Ok("yes")
        );
        let search_dirs = [
            lib_dir.as_str(),
            "/usr/lib/x86_64-linux-gnu",
            "/lib/x86_64-linux-gnu",
            "/usr/lib",
            "/lib",
        ];
        let is_glibc = |name: &str| {
            matches!(
                name,
                "c" | "m" | "dl" | "pthread" | "rt" | "util" | "anl" | "resolv"
            )
        };
        let find_static_archive = |name: &str| -> Option<&str> {
            let fname = format!("lib{name}.a");
            search_dirs
                .iter()
                .copied()
                .find(|d| std::path::Path::new(d).join(&fname).is_file())
        };
        let mut added_dirs = std::collections::HashSet::new();
        added_dirs.insert(lib_dir.clone());
        let emit_static = |name: &str, dir: &str, added: &mut std::collections::HashSet<String>| {
            if added.insert(dir.to_owned()) {
                println!("cargo:rustc-link-search=native={dir}");
            }
            println!("cargo:rustc-link-lib=static={name}");
        };
        let mut saw_stdcpp = false;
        let mut extra_static_deps: Vec<&str> = Vec::new();
        for tok in sys_libs.split_whitespace() {
            if let Some(dir) = tok.strip_prefix("-L") {
                if added_dirs.insert(dir.to_owned()) {
                    println!("cargo:rustc-link-search=native={dir}");
                }
            } else if let Some(name) = tok.strip_prefix("-l") {
                if name == "stdc++" {
                    saw_stdcpp = true;
                    if static_stdcpp {
                        println!("cargo:rustc-link-lib=static=stdc++");
                    } else {
                        println!("cargo:rustc-link-lib=dylib=stdc++");
                    }
                } else if static_sys_libs && !is_glibc(name) {
                    if let Some(dir) = find_static_archive(name) {
                        emit_static(name, dir, &mut added_dirs);
                        if name == "xml2" {
                            // Static libxml2 on Debian/Ubuntu depends on icu, lzma, z.
                            extra_static_deps.extend(["icuuc", "icudata", "lzma", "z"]);
                        }
                    } else {
                        println!("cargo:rustc-link-lib={name}");
                    }
                } else {
                    println!("cargo:rustc-link-lib={name}");
                }
            } else if tok.ends_with(".a") {
                let p = std::path::Path::new(tok);
                if let (Some(parent), Some(stem)) = (
                    p.parent().and_then(|d| d.to_str()),
                    p.file_name()
                        .and_then(|f| f.to_str())
                        .and_then(|f| f.strip_prefix("lib"))
                        .and_then(|f| f.strip_suffix(".a")),
                ) {
                    if !parent.is_empty() && added_dirs.insert(parent.to_owned()) {
                        println!("cargo:rustc-link-search=native={parent}");
                    }
                    println!("cargo:rustc-link-lib=static={stem}");
                }
            }
        }
        for dep in extra_static_deps {
            if let Some(dir) = find_static_archive(dep) {
                emit_static(dep, dir, &mut added_dirs);
            }
        }
        if !saw_stdcpp {
            if static_stdcpp {
                if let Some(dir) = find_static_archive("stdc++") {
                    emit_static("stdc++", dir, &mut added_dirs);
                } else if let Ok(out) = Command::new("g++")
                    .args(["-print-file-name=libstdc++.a"])
                    .output()
                {
                    let p = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                    let path = std::path::Path::new(&p);
                    if path.is_file() {
                        if let Some(parent) = path.parent().and_then(|d| d.to_str()) {
                            emit_static("stdc++", parent, &mut added_dirs);
                        }
                    } else {
                        println!("cargo:rustc-link-lib=static=stdc++");
                    }
                } else {
                    println!("cargo:rustc-link-lib=static=stdc++");
                }
            } else {
                println!("cargo:rustc-link-lib=dylib=stdc++");
            }
        }
        return;
    }

    let mut lib_dir = "/usr/lib".to_owned();
    let mut lib_name = "LLVM-23".to_owned();

    if let Ok(out) = Command::new(&llvm_config).args(["--libdir"]).output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !s.is_empty() {
                lib_dir = s;
            }
        }
    }
    if let Ok(out) = Command::new(&llvm_config).args(["--libnames"]).output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if let Some(stripped) = s.strip_prefix("lib").and_then(|v| v.strip_suffix(".so")) {
                lib_name = stripped.to_owned();
            }
        }
    }

    println!("cargo:rustc-link-search=native={lib_dir}");
    println!("cargo:rustc-link-lib={lib_name}");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ARTHA_LLVM_STATIC");
    println!("cargo:rerun-if-env-changed=ARTHA_LLVM_CONFIG");
    println!("cargo:rerun-if-env-changed=ARTHA_STATIC_LIBSTDCPP");
    println!("cargo:rerun-if-env-changed=ARTHA_LLVM_STATIC_SYSTEM_LIBS");

    let llvm_config = env::var("ARTHA_LLVM_CONFIG").unwrap_or_else(|_| "llvm-config".to_owned());
    let want_static = matches!(
        env::var("ARTHA_LLVM_STATIC").as_deref(),
        Ok("1") | Ok("true") | Ok("yes")
    );
    let static_sys_libs = matches!(
        env::var("ARTHA_LLVM_STATIC_SYSTEM_LIBS").as_deref(),
        Ok("1") | Ok("true") | Ok("yes")
    );

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_else(|_| "unknown".to_owned());
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "unknown".to_owned());

    if target_os == "linux" && target_arch == "x86_64" {
        configure_linux(&llvm_config, want_static, static_sys_libs);
    } else {
        panic!(
            "artha-cg-llvm: host LLVM discovery is not yet implemented for {target_arch}-{target_os} \
             (currently supported host: x86_64-linux)"
        );
    }
}
