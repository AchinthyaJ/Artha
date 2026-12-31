//! Platform-specific linker, native shim compilation, and artifact naming boundary.
//!
//! Generic compilation orchestration in [`crate`] delegates all OS-dependent
//! object naming, native C shim resolution/compilation, linker selection,
//! linker argument construction, and system library flags here.
//!
//! - Linux `x86_64`: `clang` + `mold` -> `ld.lld` -> `ld` (verified).
//! - Windows `x86_64` (Step 2 minimal): `clang.exe` targeting
//!   `x86_64-pc-windows-msvc` with `-fuse-ld=lld` -> default MSVC `link.exe`
//!   (pending native `windows-latest` CI verification).
//! - macOS targets: unimplemented; fail deterministically.

use crate::cache;
use artha_cg_llvm::SanitizeFlags;
use artha_ir::{HostSpec, TargetOs, TargetSpec};
use artha_syntax::ast::LinkLib;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Parameters for linking emitted object files and native shims into an executable.
pub struct LinkRequest<'a> {
    pub objs: &'a [PathBuf],
    pub out: &'a Path,
    pub host: &'a HostSpec,
    pub target: &'a TargetSpec,
    pub sanitize: SanitizeFlags,
    pub link_libs: &'a [LinkLib],
    pub stdlib_roots: &'a [PathBuf],
}

/// Cache telemetry produced during native C shim compilation.
#[derive(Copy, Clone, Debug, Default)]
pub struct LinkStats {
    pub native_cache_hits: usize,
    pub native_cache_misses: usize,
}

/// Computes the default output path when `-o` is omitted, using the target's
/// object or executable extension conventions.
pub fn default_output_path(input: &Path, target: &TargetSpec, emit_obj: bool) -> PathBuf {
    let art = target.artifacts();
    let stem = input.with_extension("");
    if emit_obj {
        let mut p = stem.into_os_string();
        p.push(".");
        p.push(art.obj_ext);
        PathBuf::from(p)
    } else if art.exe_ext.is_empty() {
        stem
    } else {
        let mut p = stem.into_os_string();
        p.push(".");
        p.push(art.exe_ext);
        PathBuf::from(p)
    }
}

/// Returns a temporary CGU object path using the target's object extension.
pub fn temp_obj_path(out: &Path, target: &TargetSpec, idx: usize) -> PathBuf {
    let ext = target.artifacts().obj_ext;
    let mut p = out.as_os_str().to_os_string();
    p.push(format!(".artha.cgu{idx}.tmp.{ext}"));
    PathBuf::from(p)
}

/// Returns a temporary native shim object path using the target's object extension.
pub fn temp_native_obj_path(out: &Path, target: &TargetSpec, name: &str) -> PathBuf {
    let ext = target.artifacts().obj_ext;
    let mut p = out.as_os_str().to_os_string();
    p.push(format!(".artha.native.{name}.tmp.{ext}"));
    PathBuf::from(p)
}

/// Resolves a native C shim source file under `stdlib/native/` for `target`.
///
/// Looks for a platform-independent shim (`native/{name}.c`) first, then a
/// target-OS-specific shim (`native/{name}_{suffix}.c`) derived from
/// `target.artifacts().native_shim_suffix`.
pub fn resolve_native_shim(
    stdlib_roots: &[PathBuf],
    target: &TargetSpec,
    name: &str,
) -> Option<PathBuf> {
    let suffix = target.artifacts().native_shim_suffix;
    let candidates = [
        format!("native/{name}.c"),
        format!("native/{name}_{suffix}.c"),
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

/// Constructs the sanitizer compiler/linker flag for Unix clang toolchains.
pub fn sanitize_flag_string(sanitize: SanitizeFlags) -> Option<String> {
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
    (!san_list.is_empty()).then(|| format!("-fsanitize={}", san_list.join(",")))
}

/// Locates the `clang` driver binary for `target`, honoring explicit env overrides
/// and standard Windows LLVM install locations without requiring POSIX tooling.
pub fn find_clang_binary(target: &TargetSpec) -> PathBuf {
    if let Some(p) = std::env::var_os("ARTHA_CLANG") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    if target.os == TargetOs::Windows {
        if let Some(prefix) = std::env::var_os("ARTHA_LLVM_PREFIX") {
            let candidate = PathBuf::from(prefix).join("bin").join("clang.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            let candidate = PathBuf::from(pf).join("LLVM").join("bin").join("clang.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
        if let Some(sd) = std::env::var_os("SystemDrive") {
            let candidate = PathBuf::from(sd).join("LLVM").join("bin").join("clang.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
        PathBuf::from("clang.exe")
    } else {
        PathBuf::from("clang")
    }
}

/// Returns the C compiler flags used to compile native shims for `target`.
pub fn native_shim_cflags(
    target: &TargetSpec,
    sanitize: SanitizeFlags,
) -> Result<Vec<String>, String> {
    match target.os {
        TargetOs::Linux => {
            let mut flags = vec![
                "-O2".to_owned(),
                "-fPIC".to_owned(),
                "-c".to_owned(),
                "-D_GNU_SOURCE".to_owned(),
            ];
            if let Some(sf) = sanitize_flag_string(sanitize) {
                flags.push(sf);
            }
            Ok(flags)
        }
        TargetOs::Windows => {
            if sanitize != SanitizeFlags::default() {
                return Err(format!(
                    "error: --sanitize is not yet supported on target '{}'",
                    target.triple
                ));
            }
            Ok(vec![
                "-O2".to_owned(),
                "-c".to_owned(),
                format!("--target={}", target.triple),
            ])
        }
        other => Err(format!(
            "error: native shim compiler flags are not yet implemented for target OS '{}'",
            other.as_str()
        )),
    }
}

/// Links emitted target objects and required native shims/system libraries into
/// a final executable for `req.target`.
pub fn link_executable(req: &LinkRequest<'_>) -> Result<LinkStats, String> {
    req.target
        .ensure_linking_supported(req.host)
        .map_err(|e| format!("error: {e}\n"))?;
    if req.sanitize != SanitizeFlags::default() {
        req.target
            .ensure_sanitizers_supported()
            .map_err(|e| format!("error: {e}\n"))?;
    }

    match req.target.os {
        TargetOs::Linux => link_linux_elf(req),
        TargetOs::Windows => link_windows_coff(req),
        other => Err(format!(
            "error: executable linking is not yet implemented for target OS '{}'\n",
            other.as_str()
        )),
    }
}

fn compile_native_shims(
    req: &LinkRequest<'_>,
    clang: &Path,
    cflags: &[String],
    san_flag: Option<&str>,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>, Vec<&'static str>, LinkStats), String> {
    let mut native_objs: Vec<PathBuf> = Vec::new();
    let mut temp_native_objs: Vec<PathBuf> = Vec::new();
    let mut sys_libs: Vec<&'static str> = Vec::new();
    let mut stats = LinkStats::default();
    let use_cache = cache::cache_enabled();
    let _ = &mut sys_libs;

    for lib in req.link_libs {
        let LinkLib::Native(name) = lib else { continue };
        let Some(src) = resolve_native_shim(req.stdlib_roots, req.target, name) else {
            for p in &temp_native_objs {
                let _ = std::fs::remove_file(p);
            }
            return Err(format!(
                "error: cannot find native shim '{name}' for target '{}' in stdlib/native/\n",
                req.target.triple
            ));
        };
        let src_bytes = std::fs::read(&src).map_err(|e| {
            format!("error: failed to read native shim '{}': {e}\n", src.display())
        })?;
        let cached_path = use_cache
            .then(|| {
                let key = cache::native_shim_cache_key(
                    name,
                    req.target,
                    cflags,
                    &src,
                    &src_bytes,
                    san_flag,
                );
                cache::native_obj_path(&key, req.target)
            })
            .flatten();
        if let Some(ref cp) = cached_path {
            if cache::load_valid_obj(cp, req.target).is_some() {
                stats.native_cache_hits += 1;
                native_objs.push(cp.clone());
                continue;
            }
        }
        stats.native_cache_misses += 1;
        let nobj_path = temp_native_obj_path(req.out, req.target, name);
        let mut cc = Command::new(clang);
        cc.args(cflags);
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
                    "error: failed to compile native shim '{}' ({}): {}\n",
                    src.display(),
                    res.status,
                    String::from_utf8_lossy(&res.stderr)
                ));
            }
            Err(e) => {
                for p in &temp_native_objs {
                    let _ = std::fs::remove_file(p);
                }
                return Err(format!(
                    "failed to invoke clang '{}' for native shim: {e}\n",
                    clang.display()
                ));
            }
        }
    }
    Ok((native_objs, temp_native_objs, sys_libs, stats))
}

fn link_windows_coff(req: &LinkRequest<'_>) -> Result<LinkStats, String> {
    // Allow `artha_fs` (Step 4A), `artha_proc` (Step 4B/4B.1), and `artha_net` (Step 4C: Winsock2).
    // Link `ws2_32` ONLY when `artha_net` is actually used; `shell32` ONLY for `artha_proc`.
    // Continue rejecting TLS (`artha_tls`/`ssl`/`crypto`) and threading (`artha_sys`/`pthread`) loudly.
    let mut need_shell32 = false;
    let mut need_ws2_32 = false;
    for lib in req.link_libs {
        match lib {
            LinkLib::Native(name) => {
                if name == "artha_sys" {
                    return Err(format!(
                        "error: Windows native OS shim 'artha_sys_windows.c' is not yet implemented \
                         (target '{}'); threading remains deferred past Step 4C\n",
                        req.target.triple
                    ));
                }
                if name == "artha_tls" {
                    return Err(format!(
                        "error: Windows TLS shim 'artha_tls_windows.c' is not yet implemented \
                         (target '{}'); TLS portability remains deferred past Step 4C\n",
                        req.target.triple
                    ));
                }
                if name != "artha_fs" && name != "artha_proc" && name != "artha_net" {
                    return Err(format!(
                        "error: native shim '{name}' is not supported on target '{}' in Step 4C\n",
                        req.target.triple
                    ));
                }
                if name == "artha_proc" {
                    need_shell32 = true;
                }
                if name == "artha_net" {
                    need_ws2_32 = true;
                }
                if resolve_native_shim(req.stdlib_roots, req.target, name).is_none() {
                    return Err(format!(
                        "error: native shim '{name}' is not available for target '{}' in stdlib/native/\n",
                        req.target.triple
                    ));
                }
            }
            LinkLib::System(name) => {
                if name == "pthread" {
                    return Err(format!(
                        "error: POSIX library 'pthread' is not supported on target '{}' \
                         (Windows threading support is deferred past Step 4C)\n",
                        req.target.triple
                    ));
                }
                if name == "ssl" || name == "crypto" {
                    return Err(format!(
                        "error: TLS library '{name}' is not supported on target '{}' \
                         (Windows TLS support is deferred past Step 4C)\n",
                        req.target.triple
                    ));
                }
                if name != "m" {
                    return Err(format!(
                        "error: system library linking ('{name}') is not yet supported on target '{}' \
                         (deferred past Step 4C)\n",
                        req.target.triple
                    ));
                }
            }
        }
    }

    let clang = find_clang_binary(req.target);
    let cflags = native_shim_cflags(req.target, req.sanitize)?;
    let (native_objs, temp_native_objs, _sys_libs, stats) =
        compile_native_shims(req, &clang, &cflags, None)?;

    let linkers = ["-fuse-ld=lld", ""];
    let mut last_err = String::new();
    let mut succeeded = false;
    for flag in linkers {
        let mut cmd = Command::new(&clang);
        cmd.arg(format!("--target={}", req.target.triple));
        if !flag.is_empty() {
            cmd.arg(flag);
        }
        // Pass each PathBuf as its own argv entry (safe for paths containing spaces).
        for obj in req.objs {
            cmd.arg(obj);
        }
        for obj in &native_objs {
            cmd.arg(obj);
        }
        if need_shell32 {
            cmd.arg("-lshell32");
        }
        if need_ws2_32 {
            cmd.arg("-lws2_32");
        }
        // Ensure UCRT `printf` resolves cleanly across MSVC toolset versions.
        cmd.arg("-llegacy_stdio_definitions");
        cmd.arg("-o").arg(req.out);
        match cmd.output() {
            Ok(res) if res.status.success() => {
                succeeded = true;
                break;
            }
            Ok(res) => {
                last_err = format!(
                    "error: '{}' {} failed ({}):\nstdout: {}\nstderr: {}\n",
                    clang.display(),
                    flag,
                    res.status,
                    String::from_utf8_lossy(&res.stdout).trim(),
                    String::from_utf8_lossy(&res.stderr).trim()
                );
            }
            Err(e) => {
                last_err = format!(
                    "error: failed to invoke clang linker '{}' for target '{}': {e}\n\
                     Ensure LLVM (clang.exe + lld-link.exe) and MSVC Build Tools are installed \
                     (set ARTHA_CLANG or ARTHA_LLVM_PREFIX if not on PATH).\n",
                    clang.display(),
                    req.target.triple
                );
                break;
            }
        }
    }
    for p in &temp_native_objs {
        let _ = std::fs::remove_file(p);
    }
    if succeeded {
        Ok(stats)
    } else {
        Err(last_err)
    }
}

fn link_linux_elf(req: &LinkRequest<'_>) -> Result<LinkStats, String> {
    let linkers = ["-fuse-ld=mold", "-fuse-ld=lld", ""];
    let san_flag = sanitize_flag_string(req.sanitize);
    let cflags = native_shim_cflags(req.target, req.sanitize)?;
    let clang = PathBuf::from("clang");

    let mut sys_libs: Vec<&str> = Vec::new();
    for lib in req.link_libs {
        if let LinkLib::System(name) = lib {
            if !sys_libs.contains(&name.as_str()) {
                sys_libs.push(name.as_str());
            }
        }
    }

    let (native_objs, temp_native_objs, _, stats) =
        compile_native_shims(req, &clang, &cflags, san_flag.as_deref())?;

    let mut last_err = String::new();
    let mut succeeded = false;
    for flag in linkers {
        let mut cmd = Command::new(&clang);
        if !flag.is_empty() {
            cmd.arg(flag);
        }
        if let Some(ref sf) = san_flag {
            cmd.arg(sf);
        }
        for obj in req.objs {
            cmd.arg(obj);
        }
        for obj in &native_objs {
            cmd.arg(obj);
        }
        for lib in &sys_libs {
            cmd.arg(format!("-l{lib}"));
        }
        cmd.arg("-o").arg(req.out);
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
        Ok(stats)
    } else {
        Err(last_err)
    }
}
