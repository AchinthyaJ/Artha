//! Platform-specific linker, native shim compilation, and artifact naming boundary.
//!
//! Generic compilation orchestration in [`crate`] delegates all OS-dependent
//! object naming, native C shim resolution/compilation, linker selection,
//! linker argument construction, and system library flags here.
//!
//! Currently only Linux `x86_64` (`clang` + `mold` -> `ld.lld` -> `ld`) is
//! implemented. Other targets fail deterministically via explicit errors.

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
        other => Err(format!(
            "error: executable linking is not yet implemented for target OS '{}'\n",
            other.as_str()
        )),
    }
}

fn link_linux_elf(req: &LinkRequest<'_>) -> Result<LinkStats, String> {
    let linkers = ["-fuse-ld=mold", "-fuse-ld=lld", ""];
    let san_flag = sanitize_flag_string(req.sanitize);
    let cflags = native_shim_cflags(req.target, req.sanitize)?;

    let mut native_objs: Vec<PathBuf> = Vec::new();
    let mut temp_native_objs: Vec<PathBuf> = Vec::new();
    let mut sys_libs: Vec<&str> = Vec::new();
    let mut stats = LinkStats::default();
    let use_cache = cache::cache_enabled();

    for lib in req.link_libs {
        match lib {
            LinkLib::System(name) => {
                if !sys_libs.contains(&name.as_str()) {
                    sys_libs.push(name.as_str());
                }
            }
            LinkLib::Native(name) => {
                let Some(src) = resolve_native_shim(req.stdlib_roots, req.target, name) else {
                    for p in &temp_native_objs {
                        let _ = std::fs::remove_file(p);
                    }
                    return Err(format!(
                        "error: cannot find native shim '{name}' for target '{}' in stdlib/native/",
                        req.target.triple
                    ));
                };
                let src_bytes = std::fs::read(&src).map_err(|e| {
                    format!("error: failed to read native shim '{}': {e}", src.display())
                })?;
                let cached_path = use_cache
                    .then(|| {
                        let key = cache::native_shim_cache_key(
                            name,
                            req.target,
                            &cflags,
                            &src,
                            &src_bytes,
                            san_flag.as_deref(),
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
                let mut cc = Command::new("clang");
                cc.args(&cflags);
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
                            "error: failed to compile native shim '{}' ({}): {}",
                            src.display(),
                            res.status,
                            String::from_utf8_lossy(&res.stderr)
                        ));
                    }
                    Err(e) => {
                        for p in &temp_native_objs {
                            let _ = std::fs::remove_file(p);
                        }
                        return Err(format!("failed to invoke clang for native shim: {e}"));
                    }
                }
            }
        }
    }

    let mut last_err = String::new();
    let mut succeeded = false;
    for flag in linkers {
        let mut cmd = Command::new("clang");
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
