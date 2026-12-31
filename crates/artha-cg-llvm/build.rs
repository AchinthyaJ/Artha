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

fn parse_llvm_config_header(header: &std::path::Path) -> Option<(u32, u32, u32)> {
    let text = std::fs::read_to_string(header).ok()?;
    let find_num = |macro_name: &str| -> Option<u32> {
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("#define") {
                let mut parts = rest.split_whitespace();
                if parts.next() == Some(macro_name) {
                    return parts.next()?.parse().ok();
                }
            }
        }
        None
    };
    Some((
        find_num("LLVM_VERSION_MAJOR")?,
        find_num("LLVM_VERSION_MINOR")?,
        find_num("LLVM_VERSION_PATCH")?,
    ))
}

fn find_windows_llvm_prefix(llvm_config: &str) -> Option<std::path::PathBuf> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Some(p) = env::var_os("ARTHA_LLVM_PREFIX") {
        if !p.is_empty() {
            candidates.push(std::path::PathBuf::from(p));
        }
    }
    if llvm_config != "llvm-config" {
        if let Some(bin_dir) = std::path::Path::new(llvm_config).parent() {
            if let Some(prefix) = bin_dir.parent() {
                candidates.push(prefix.to_path_buf());
            }
        }
    }
    // Probe llvm-config.exe if available on PATH (e.g. community/source builds).
    if let Ok(out) = Command::new(llvm_config).args(["--prefix"]).output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !s.is_empty() {
                candidates.push(std::path::PathBuf::from(s));
            }
        }
    }
    if let Some(pf) = env::var_os("ProgramFiles") {
        candidates.push(std::path::PathBuf::from(pf).join("LLVM"));
    }
    if let Some(sd) = env::var_os("SystemDrive") {
        candidates.push(std::path::PathBuf::from(sd).join("LLVM"));
    }
    candidates.into_iter().find(|p| p.join("include").join("llvm-c").join("Core.h").is_file())
}

fn configure_windows(llvm_config: &str, want_static: bool, _static_sys_libs: bool) {
    println!("cargo:rerun-if-env-changed=ARTHA_LLVM_PREFIX");
    let Some(prefix) = find_windows_llvm_prefix(llvm_config) else {
        panic!(
            "artha-cg-llvm: could not locate a Windows LLVM installation containing \
             include/llvm-c/Core.h.\n\
             Install the official LLVM 23 Windows x64 toolchain (or build from source) \
             and set ARTHA_LLVM_PREFIX to its root directory (e.g. C:\\Program Files\\LLVM)."
        );
    };

    // Verify LLVM version via header (official Windows installers omit llvm-config.exe).
    let cfg_header = prefix.join("include").join("llvm").join("Config").join("llvm-config.h");
    if let Some((major, minor, patch)) = parse_llvm_config_header(&cfg_header) {
        if major < 22 {
            panic!(
                "artha-cg-llvm: found LLVM {major}.{minor}.{patch} at '{}', \
                 but Artha requires LLVM 23.x (minimum 22.x for opaque-pointer C API compatibility).",
                prefix.display()
            );
        }
        if major != 23 {
            println!(
                "cargo:warning=artha-cg-llvm: building against LLVM {major}.{minor}.{patch} at '{}' \
                 (Linux baseline uses LLVM 23.1.5; disclose version delta in reports).",
                prefix.display()
            );
        }
    } else if let Ok(out) = Command::new(llvm_config).args(["--version"]).output() {
        if out.status.success() {
            let ver = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !ver.starts_with("23.") && !ver.starts_with("22.") {
                println!(
                    "cargo:warning=artha-cg-llvm: detected LLVM version '{ver}' (Linux baseline uses LLVM 23.1.5)."
                );
            }
        }
    }

    let lib_dir = prefix.join("lib");
    let bin_dir = prefix.join("bin");
    println!("cargo:rustc-link-search=native={}", lib_dir.display());

    if want_static {
        // Static linking on Windows requires llvm-config.exe (not bundled in official .exe/.msi).
        let exe = if prefix.join("bin").join("llvm-config.exe").is_file() {
            prefix.join("bin").join("llvm-config.exe").to_string_lossy().into_owned()
        } else {
            llvm_config.to_owned()
        };
        let libs = run_llvm_config(
            &exe,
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
            } else if tok.ends_with(".lib") {
                let p = std::path::Path::new(tok);
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    println!("cargo:rustc-link-lib=static={stem}");
                }
            }
        }
        let sys_libs = run_llvm_config(&exe, &["--link-static", "--system-libs"]);
        for tok in sys_libs.split_whitespace() {
            if let Some(name) = tok.strip_prefix("-l") {
                println!("cargo:rustc-link-lib={name}");
            } else if tok.ends_with(".lib") {
                let p = std::path::Path::new(tok);
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    println!("cargo:rustc-link-lib={stem}");
                }
            }
        }
        return;
    }

    // Default dynamic C API link: matches official LLVM Windows installer (`lib/LLVM-C.lib` + `bin/LLVM-C.dll`).
    let import_lib = lib_dir.join("LLVM-C.lib");
    if !import_lib.is_file() {
        panic!(
            "artha-cg-llvm: found LLVM headers at '{}' but missing '{}'.\n\
             Verify that the LLVM installation includes the C API import library LLVM-C.lib \
             (or set ARTHA_LLVM_STATIC=1 with a build providing llvm-config.exe).",
            prefix.display(),
            import_lib.display()
        );
    }
    println!("cargo:rustc-link-lib=dylib=LLVM-C");
    let dll = bin_dir.join("LLVM-C.dll");
    if !dll.is_file() {
        println!(
            "cargo:warning=artha-cg-llvm: expected runtime DLL '{}' was not found; \
             ensure LLVM-C.dll is available on PATH or beside arthac.exe.",
            dll.display()
        );
    }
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
    } else if target_os == "windows" && target_arch == "x86_64" {
        configure_windows(&llvm_config, want_static, static_sys_libs);
    } else {
        panic!(
            "artha-cg-llvm: host LLVM discovery is not yet implemented for {target_arch}-{target_os} \
             (currently supported hosts: x86_64-linux, x86_64-windows)"
        );
    }
}
