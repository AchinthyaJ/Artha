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
            if sanitize.undefined || sanitize.thread {
                return Err(format!(
                    "error: only --sanitize=address is supported on target '{}' (--sanitize=undefined and --sanitize=thread remain unimplemented)",
                    target.triple
                ));
            }
            let mut flags = vec![
                "-O2".to_owned(),
                "-c".to_owned(),
                format!("--target={}", target.triple),
            ];
            if sanitize.address {
                flags.push("-fsanitize=address".to_owned());
                flags.push("-g".to_owned());
            }
            Ok(flags)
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
            .ensure_sanitize_flags_supported(
                req.sanitize.address,
                req.sanitize.undefined,
                req.sanitize.thread,
            )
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

fn find_win_prefix(env_var: &str, header_rel: &str, default_subdirs: &[&str]) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(env_var) {
        if !p.is_empty() {
            let pb = PathBuf::from(p);
            if pb.join(header_rel).is_file() {
                return Some(pb);
            }
        }
    }
    for vcpkg_var in ["VCPKG_INSTALLATION_ROOT", "VCPKG_ROOT"] {
        if let Some(root) = std::env::var_os(vcpkg_var) {
            if !root.is_empty() {
                let r = PathBuf::from(root);
                for triplet in ["x64-windows", "x64-windows-static", "x64-windows-static-md"] {
                    let cand = r.join("installed").join(triplet);
                    if cand.join(header_rel).is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }
    for base_var in ["ProgramFiles", "SystemDrive"] {
        if let Some(base) = std::env::var_os(base_var) {
            let b = PathBuf::from(base);
            for sub in default_subdirs {
                let cand = b.join(sub);
                if cand.join(header_rel).is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn find_win_lib_name(prefix: &Path, candidates: &[&str]) -> Option<(&'static str, PathBuf)> {
    for dir_rel in ["lib", "lib/VC/x64/MD", "lib/VC"] {
        let dir = prefix.join(dir_rel);
        for name in candidates {
            if dir.join(format!("{name}.lib")).is_file() {
                let leaked: &'static str = match *name {
                    "zlib" => "zlib",
                    "zlib1" => "zlib1",
                    "zdll" => "zdll",
                    "zlibwapi" => "zlibwapi",
                    "zlibstatic" => "zlibstatic",
                    "libz" => "libz",
                    "z" => "z",
                    "zs" => "zs",
                    "libssl" => "libssl",
                    "ssl" => "ssl",
                    "libcrypto" => "libcrypto",
                    "crypto" => "crypto",
                    _ => continue,
                };
                return Some((leaked, dir));
            }
        }
    }
    None
}

fn link_windows_coff(req: &LinkRequest<'_>) -> Result<LinkStats, String> {
    // Allow all implemented Windows native shims:
    //   `artha_fs` (4A), `artha_proc` (4B/4B.1), `artha_net` (4C),
    //   `artha_sys` (4D), `artha_compress` / `artha_crypto` / `artha_tls` (4E).
    // System libs (`ws2_32`, `shell32`, `crypt32`, `zlib`, `openssl`) are linked
    // strictly on demand when the corresponding module is imported.
    let mut need_shell32 = false;
    let mut need_ws2_32 = false;
    let mut need_zlib = false;
    let mut need_ssl = false;
    let mut need_crypto = false;

    for lib in req.link_libs {
        match lib {
            LinkLib::Native(name) => {
                match name.as_str() {
                    "artha_fs" | "artha_sys" => {}
                    "artha_proc" => need_shell32 = true,
                    "artha_net" => need_ws2_32 = true,
                    "artha_compress" => need_zlib = true,
                    "artha_crypto" => need_crypto = true,
                    "artha_tls" => {
                        need_ssl = true;
                        need_crypto = true;
                        need_ws2_32 = true;
                    }
                    _ => {
                        return Err(format!(
                            "error: native shim '{name}' is not supported on target '{}'\n",
                            req.target.triple
                        ));
                    }
                }
                if resolve_native_shim(req.stdlib_roots, req.target, name).is_none() {
                    return Err(format!(
                        "error: native shim '{name}' is not available for target '{}' in stdlib/native/\n",
                        req.target.triple
                    ));
                }
            }
            LinkLib::System(name) => match name.as_str() {
                // `m` lives in UCRT; `pthread` semantics live in Win32 kernel32 via artha_sys_windows.c.
                "m" | "pthread" => {}
                "z" => need_zlib = true,
                "ssl" => {
                    need_ssl = true;
                    need_crypto = true;
                }
                "crypto" => need_crypto = true,
                _ => {
                    return Err(format!(
                        "error: system library linking ('{name}') is not yet supported on target '{}'\n",
                        req.target.triple
                    ));
                }
            },
        }
    }

    let clang = find_clang_binary(req.target);
    let mut cflags = native_shim_cflags(req.target, req.sanitize)?;
    let san_flag = req.sanitize.address.then_some("-fsanitize=address");
    let mut extra_lib_dirs: Vec<PathBuf> = Vec::new();
    let mut extra_libs: Vec<&'static str> = Vec::new();

    if need_zlib {
        let Some(zp) = find_win_prefix("ARTHA_ZLIB_PREFIX", "include/zlib.h", &["zlib"]) else {
            return Err(format!(
                "error: zlib headers/library not found for target '{}'. \
                 Install zlib (e.g. `vcpkg install zlib:x64-windows`) or set ARTHA_ZLIB_PREFIX.\n",
                req.target.triple
            ));
        };
        let Some((zlib_name, zlib_dir)) = find_win_lib_name(
            &zp,
            &["zlib", "zlib1", "zdll", "zlibwapi", "zlibstatic", "libz", "z", "zs"],
        ) else {
            return Err(format!(
                "error: zlib import/static library not found under '{}' (expected zlib/zlib1/zdll/zlibstatic/libz/z/zs .lib).\n",
                zp.display()
            ));
        };
        cflags.push(format!("-I{}", zp.join("include").display()));
        if !extra_lib_dirs.contains(&zlib_dir) {
            extra_lib_dirs.push(zlib_dir);
        }
        extra_libs.push(zlib_name);
    }

    if need_crypto || need_ssl {
        let Some(op) = find_win_prefix(
            "ARTHA_OPENSSL_PREFIX",
            "include/openssl/ssl.h",
            &["OpenSSL-Win64", "OpenSSL"],
        ) else {
            return Err(format!(
                "error: OpenSSL headers/libraries not found for target '{}'. \
                 Install OpenSSL (e.g. `vcpkg install openssl:x64-windows`) or set ARTHA_OPENSSL_PREFIX.\n",
                req.target.triple
            ));
        };
        cflags.push(format!("-I{}", op.join("include").display()));
        if need_ssl {
            let Some((ssl_name, ssl_dir)) = find_win_lib_name(&op, &["libssl", "ssl"]) else {
                return Err(format!(
                    "error: OpenSSL libssl not found under '{}' (expected libssl.lib/ssl.lib).\n",
                    op.display()
                ));
            };
            if !extra_lib_dirs.contains(&ssl_dir) {
                extra_lib_dirs.push(ssl_dir);
            }
            extra_libs.push(ssl_name);
        }
        if need_crypto {
            let Some((cr_name, cr_dir)) = find_win_lib_name(&op, &["libcrypto", "crypto"]) else {
                return Err(format!(
                    "error: OpenSSL libcrypto not found under '{}' (expected libcrypto.lib/crypto.lib).\n",
                    op.display()
                ));
            };
            if !extra_lib_dirs.contains(&cr_dir) {
                extra_lib_dirs.push(cr_dir);
            }
            extra_libs.push(cr_name);
        }
        extra_libs.push("crypt32");
        extra_libs.push("advapi32");
        extra_libs.push("user32");
        need_ws2_32 = true;
    }

    let (native_objs, temp_native_objs, _sys_libs, stats) =
        compile_native_shims(req, &clang, &cflags, san_flag)?;

    let linkers = ["-fuse-ld=lld", ""];
    let mut last_err = String::new();
    let mut succeeded = false;
    for flag in linkers {
        let mut cmd = Command::new(&clang);
        cmd.arg(format!("--target={}", req.target.triple));
        if !flag.is_empty() {
            cmd.arg(flag);
        }
        if req.sanitize.address {
            cmd.arg("-fsanitize=address");
        }
        // Pass each PathBuf as its own argv entry (safe for paths containing spaces).
        for obj in req.objs {
            cmd.arg(obj);
        }
        for obj in &native_objs {
            cmd.arg(obj);
        }
        for dir in &extra_lib_dirs {
            cmd.arg(format!("-L{}", dir.display()));
        }
        for lib in &extra_libs {
            cmd.arg(format!("-l{lib}"));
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
        if req.sanitize.address {
            if let Some(dll) = find_win_asan_dll(&clang) {
                if let Some(parent) = req.out.parent() {
                    let dst = parent.join("clang_rt.asan_dynamic-x86_64.dll");
                    let _ = std::fs::copy(&dll, &dst);
                }
            }
        }
        Ok(stats)
    } else {
        Err(last_err)
    }
}

fn find_win_asan_dll(clang: &Path) -> Option<PathBuf> {
    // Prefer the exact resource dir belonging to the invoked `clang.exe` so the
    // runtime DLL matches the linked `clang_rt.asan_dynamic_runtime_thunk` ABI.
    if let Ok(out) = Command::new(clang).arg("--print-resource-dir").output() {
        if out.status.success() {
            let res_dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            let cand = res_dir
                .join("lib")
                .join("windows")
                .join("clang_rt.asan_dynamic-x86_64.dll");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(bin) = clang.parent() {
        if let Some(prefix) = bin.parent() {
            roots.push(prefix.to_path_buf());
        }
    }
    if let Some(p) = std::env::var_os("ARTHA_LLVM_PREFIX") {
        roots.push(PathBuf::from(p));
    }
    let mut best: Option<(u32, PathBuf)> = None;
    for root in roots {
        let clang_lib = root.join("lib").join("clang");
        let Ok(entries) = std::fs::read_dir(&clang_lib) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let ver: u32 = name
                .to_string_lossy()
                .split('.')
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let cand = entry
                .path()
                .join("lib")
                .join("windows")
                .join("clang_rt.asan_dynamic-x86_64.dll");
            if cand.is_file() && best.as_ref().is_none_or(|(bv, _)| ver > *bv) {
                best = Some((ver, cand));
            }
        }
    }
    best.map(|(_, p)| p)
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
