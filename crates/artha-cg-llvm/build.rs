use std::process::Command;

fn main() {
    let mut lib_dir = "/usr/lib".to_owned();
    let mut lib_name = "LLVM-23".to_owned();

    if let Ok(out) = Command::new("llvm-config").args(["--libdir"]).output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !s.is_empty() {
                lib_dir = s;
            }
        }
    }
    if let Ok(out) = Command::new("llvm-config").args(["--libnames"]).output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if let Some(stripped) = s.strip_prefix("lib").and_then(|v| v.strip_suffix(".so")) {
                lib_name = stripped.to_owned();
            }
        }
    }

    println!("cargo:rustc-link-search=native={lib_dir}");
    println!("cargo:rustc-link-lib={lib_name}");
    println!("cargo:rerun-if-changed=build.rs");
}
