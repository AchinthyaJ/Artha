//! Content-addressed disk cache for native C shim objects and LLVM CGU objects.
//!
//! Zero external dependencies: includes a compact FIPS 180-4 SHA-256 implementation,
//! atomic write-via-rename, target-format object header validation against corrupted
//! entries, and explicit opt-out via `--no-cache` or `ARTHA_NO_CACHE=1`.
//!
//! Cache keys explicitly incorporate target triple, architecture, OS, ABI,
//! calling convention, object format, pointer width, endianness, data layout
//! (when populated), CPU, features, unwind mode, compiler version, and backend
//! toolchain version so incompatible artifacts can never be reused across targets.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static CLANG_VER: OnceLock<String> = OnceLock::new();

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming FIPS 180-4 SHA-256 hasher.
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Sha256 {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn update_len_prefixed(&mut self, data: &[u8]) {
        self.update(&(data.len() as u64).to_le_bytes());
        self.update(data);
    }

    pub fn update_u64(&mut self, v: u64) {
        self.update(&v.to_le_bytes());
    }

    pub fn update_u32(&mut self, v: u32) {
        self.update(&v.to_le_bytes());
    }

    pub fn update_u8(&mut self, v: u8) {
        self.update(&[v]);
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    pub fn finish_hex(self) -> String {
        let d = self.finish();
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(64);
        for b in d {
            s.push(HEX[(b >> 4) as usize] as char);
            s.push(HEX[(b & 0xf) as usize] as char);
        }
        s
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finish_hex()
}

pub fn cache_enabled() -> bool {
    match std::env::var_os("ARTHA_NO_CACHE") {
        Some(v) => v.is_empty() || v == "0",
        None => true,
    }
}

pub fn cache_dir() -> Option<PathBuf> {
    if !cache_enabled() {
        return None;
    }
    if let Some(d) = std::env::var_os("ARTHA_CACHE_DIR") {
        if !d.is_empty() {
            return Some(PathBuf::from(d));
        }
    }
    if let Ok(host) = artha_ir::HostSpec::detect() {
        return cache_dir_for_host(&host);
    }
    None
}

/// Resolves the default user cache directory for the compiler **host** OS.
///
/// Honors `ARTHA_CACHE_DIR` first; otherwise uses platform conventions.
pub fn cache_dir_for_host(host: &artha_ir::HostSpec) -> Option<PathBuf> {
    if !cache_enabled() {
        return None;
    }
    if let Some(d) = std::env::var_os("ARTHA_CACHE_DIR") {
        if !d.is_empty() {
            return Some(PathBuf::from(d));
        }
    }
    match host.os {
        artha_ir::TargetOs::Linux => {
            if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
                if !xdg.is_empty() {
                    return Some(PathBuf::from(xdg).join("artha"));
                }
            }
            if let Some(home) = std::env::var_os("HOME") {
                if !home.is_empty() {
                    return Some(PathBuf::from(home).join(".cache").join("artha"));
                }
            }
            None
        }
        artha_ir::TargetOs::MacOs => std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join("Library").join("Caches").join("artha")),
        artha_ir::TargetOs::Windows => std::env::var_os("LOCALAPPDATA")
            .filter(|d| !d.is_empty())
            .map(|d| PathBuf::from(d).join("artha").join("cache"))
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .filter(|h| !h.is_empty())
                    .map(|h| PathBuf::from(h).join("AppData").join("Local").join("artha").join("cache"))
            }),
    }
}

pub fn native_obj_path(key_hex: &str, target: &artha_ir::TargetSpec) -> Option<PathBuf> {
    let ext = target.artifacts().obj_ext;
    cache_dir().map(|d| d.join("native").join(format!("{key_hex}.{ext}")))
}

pub fn cgu_obj_path(key_hex: &str, target: &artha_ir::TargetSpec) -> Option<PathBuf> {
    let ext = target.artifacts().obj_ext;
    cache_dir().map(|d| d.join("obj").join(format!("{key_hex}.{ext}")))
}

/// Loads a cached object file if it exists and passes container format and
/// architecture validation for `target`. Automatically removes corrupted or
/// mismatched entries.
pub fn load_valid_obj(path: &Path, target: &artha_ir::TargetSpec) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    if target.object_format.validate_for_arch(&bytes, target.arch) {
        Some(bytes)
    } else {
        let _ = std::fs::remove_file(path);
        None
    }
}

/// Loads a cached ELF64 object file if it exists and passes header validation.
pub fn load_valid_elf_obj(path: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    if artha_ir::ObjectFormat::Elf.validate_object_header(&bytes) {
        Some(bytes)
    } else {
        let _ = std::fs::remove_file(path);
        None
    }
}

/// Atomically writes `bytes` to `path` via a unique sibling temp file and rename.
/// On Windows, retries briefly if another process transiently holds the target open.
pub fn store_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "cache path missing parent")
    })?;
    std::fs::create_dir_all(parent)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(".tmp.{pid}.{seq}"));
    let tmp_path = PathBuf::from(tmp);
    let res = (|| {
        std::fs::write(&tmp_path, bytes)?;
        #[cfg(windows)]
        {
            let mut last_err = None;
            for attempt in 0..3 {
                match std::fs::rename(&tmp_path, path) {
                    Ok(()) => return Ok(()),
                    Err(e) if attempt < 2 => {
                        last_err = Some(e);
                        std::thread::sleep(std::time::Duration::from_millis(5 * (attempt + 1)));
                    }
                    Err(e) => return Err(e),
                }
            }
            return Err(last_err.unwrap_or_else(|| std::io::Error::other("rename failed")));
        }
        #[cfg(not(windows))]
        {
            std::fs::rename(&tmp_path, path)
        }
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    res
}

pub fn clang_version() -> &'static str {
    CLANG_VER
        .get_or_init(|| {
            let clang = artha_ir::HostSpec::detect()
                .and_then(|h| h.default_target())
                .map(|t| crate::platform::find_clang_binary(&t))
                .unwrap_or_else(|_| PathBuf::from("clang"));
            Command::new(clang)
                .arg("--version")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .unwrap_or_else(|| "clang-unknown".to_owned())
        })
        .as_str()
}

fn hash_target_identity(h: &mut Sha256, target: &artha_ir::TargetSpec) {
    h.update_len_prefixed(target.triple.as_bytes());
    h.update_len_prefixed(target.arch.as_str().as_bytes());
    h.update_len_prefixed(target.os.as_str().as_bytes());
    h.update_len_prefixed(target.abi.as_str().as_bytes());
    h.update_len_prefixed(target.calling_conv.as_str().as_bytes());
    h.update_len_prefixed(target.object_format.as_str().as_bytes());
    h.update_len_prefixed(target.pointer_width.as_str().as_bytes());
    h.update_len_prefixed(target.endianness.as_str().as_bytes());
    h.update_len_prefixed(target.data_layout.as_deref().unwrap_or("").as_bytes());
    h.update_len_prefixed(target.cpu.as_bytes());
    h.update_len_prefixed(target.features.as_bytes());
    h.update_u8(target.pic as u8);
    h.update_u8(match target.unwind {
        artha_ir::UnwindMode::Abort => 0,
    });
}

/// Computes a content-addressed cache key for a native C shim object file,
/// covering compiler version, clang version, full **target** identity (never
/// host `std::env::consts`), compiler flags, sanitizer flags, `.c` bytes,
/// and every `.h` header in the shim's directory.
pub fn native_shim_cache_key(
    shim_name: &str,
    target: &artha_ir::TargetSpec,
    cflags: &[String],
    src_path: &Path,
    src_bytes: &[u8],
    san_flag: Option<&str>,
) -> String {
    let mut h = Sha256::new();
    h.update_len_prefixed(b"artha-native-v2");
    h.update_len_prefixed(env!("CARGO_PKG_VERSION").as_bytes());
    h.update_len_prefixed(clang_version().as_bytes());
    hash_target_identity(&mut h, target);
    h.update_u64(cflags.len() as u64);
    for f in cflags {
        h.update_len_prefixed(f.as_bytes());
    }
    h.update_len_prefixed(san_flag.unwrap_or("").as_bytes());
    h.update_len_prefixed(shim_name.as_bytes());
    h.update_len_prefixed(src_bytes);

    if let Some(dir) = src_path.parent() {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let mut headers: Vec<(String, PathBuf)> = Vec::new();
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().and_then(|s| s.to_str()) == Some("h") {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    headers.push((name, p));
                }
            }
            headers.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, p) in headers {
                if let Ok(bytes) = std::fs::read(&p) {
                    h.update_len_prefixed(name.as_bytes());
                    h.update_len_prefixed(&bytes);
                }
            }
        }
    }
    h.finish_hex()
}

/// Computes a deterministic SHA-256 key for a single LLVM CGU object file.
/// Hashes compiler version, LLVM version, target spec, opt level, sanitizer flags,
/// exact AIR of defined functions (referencing callees by symbol name so unrelated
/// FuncId shifts don't invalidate unaffected CGUs), referenced callee signatures,
/// and all struct/enum/type definitions.
pub fn cgu_cache_key(
    unit: &artha_ir::AirModule,
    types: &artha_sema::TypeInterner,
    structs: &[artha_sema::StructDef],
    enums: &[artha_sema::EnumDef],
    target: &artha_ir::TargetSpec,
    opt: artha_ir::OptLevel,
    sanitize: artha_cg_llvm::SanitizeFlags,
    defined_range: &std::ops::Range<usize>,
    cross_cgu_called: &std::collections::HashSet<artha_sema::FuncId>,
) -> String {
    use artha_ir::{InstKind, Terminator};
    use std::collections::{BTreeSet, HashMap};

    let mut h = Sha256::new();
    h.update_len_prefixed(b"artha-cgu-v2");
    h.update_len_prefixed(env!("CARGO_PKG_VERSION").as_bytes());
    h.update_len_prefixed(b"llvm-c-api");
    h.update_len_prefixed(artha_cg_llvm::llvm_version().as_bytes());
    hash_target_identity(&mut h, target);
    h.update_u8(match opt {
        artha_ir::OptLevel::Dev => 0,
        artha_ir::OptLevel::Lean => 1,
        artha_ir::OptLevel::ReleaseO2 => 2,
        artha_ir::OptLevel::ReleaseO3 => 3,
    });
    h.update_u8(sanitize.address as u8);
    h.update_u8(sanitize.undefined as u8);
    h.update_u8(sanitize.thread as u8);

    // Map FuncId -> symbol name + index for stable hashing across unrelated additions.
    let fn_by_id: HashMap<artha_sema::FuncId, usize> = unit
        .fns
        .iter()
        .enumerate()
        .map(|(i, f)| (f.id, i))
        .collect();

    // Hash all type/struct/enum definitions conservatively so layout/Drop/ABI changes invalidate cleanly.
    h.update_u64(types.len() as u64);
    for tid in 0..types.len() {
        let id = artha_sema::TypeId(tid as u32);
        let k_snap = format!("{:?}", types.kind(id));
        h.update_len_prefixed(k_snap.as_bytes());
        h.update_u8(types.flags(id).0);
    }
    for s in structs {
        let s_snap = format!("{:?}", s);
        h.update_len_prefixed(s_snap.as_bytes());
    }
    for e in enums {
        let e_snap = format!("{:?}", e);
        h.update_len_prefixed(e_snap.as_bytes());
    }

    // Hash every defined function in this CGU and collect referenced callees.
    let mut ref_callees: BTreeSet<usize> = BTreeSet::new();
    let mut def_count = 0u64;
    for idx in defined_range.clone() {
        let Some(f) = unit.fns.get(idx) else { continue };
        if f.is_extern_c {
            continue;
        }
        def_count += 1;
        h.update_len_prefixed(f.name.as_bytes());
        h.update_u8(f.is_pub as u8);
        h.update_u8(f.no_mangle as u8);
        h.update_u8(cross_cgu_called.contains(&f.id) as u8);
        h.update_u32(f.ret.0);
        h.update_u64(f.params.len() as u64);
        for p in &f.params {
            h.update_u32(p.local.0);
            h.update_u32(p.ty.0);
            h.update_u8(p.mode as u8);
            h.update_u8(p.alias_proof as u8);
        }
        h.update_u64(f.locals.len() as u64);
        for l in &f.locals {
            h.update_u32(l.id.0);
            h.update_u32(l.ty.0);
            h.update_u8(l.is_inout_ptr as u8);
        }
        h.update_u64(f.insts.len() as u64);
        for inst in &f.insts {
            h.update_u32(inst.ty.0);
            match &inst.kind {
                InstKind::Call(callee, args) => {
                    h.update_u8(0xCA);
                    if let Some(&cidx) = fn_by_id.get(callee) {
                        h.update_len_prefixed(unit.fns[cidx].name.as_bytes());
                        ref_callees.insert(cidx);
                    } else {
                        h.update_u32(callee.0);
                    }
                    h.update_u64(args.len() as u64);
                    for a in args {
                        h.update_u32(a.0);
                    }
                }
                InstKind::FnAddr(callee) => {
                    h.update_u8(0xFA);
                    if let Some(&cidx) = fn_by_id.get(callee) {
                        h.update_len_prefixed(unit.fns[cidx].name.as_bytes());
                        ref_callees.insert(cidx);
                    } else {
                        h.update_u32(callee.0);
                    }
                }
                other => {
                    let s = format!("{other:?}");
                    h.update_u8(0x01);
                    h.update_len_prefixed(s.as_bytes());
                }
            }
        }
        h.update_u64(f.blocks.len() as u64);
        for b in &f.blocks {
            h.update_u64(b.insts.len() as u64);
            for v in &b.insts {
                h.update_u32(v.0);
            }
            match &b.term {
                Terminator::Jump(bb) => {
                    h.update_u8(0);
                    h.update_u32(bb.0);
                }
                Terminator::Branch { cond, then_bb, else_bb } => {
                    h.update_u8(1);
                    h.update_u32(cond.0);
                    h.update_u32(then_bb.0);
                    h.update_u32(else_bb.0);
                }
                Terminator::Return(Some(v)) => {
                    h.update_u8(2);
                    h.update_u32(v.0);
                }
                Terminator::Return(None) => h.update_u8(3),
                Terminator::Trap => h.update_u8(4),
                Terminator::Unreachable => h.update_u8(5),
            }
        }
    }
    h.update_u64(def_count);

    // Hash signatures of all referenced callees (sorted by symbol name for determinism).
    let mut sigs: Vec<_> = ref_callees
        .into_iter()
        .map(|i| &unit.fns[i])
        .collect();
    sigs.sort_by(|a, b| a.name.cmp(&b.name));
    h.update_u64(sigs.len() as u64);
    for cf in sigs {
        h.update_len_prefixed(cf.name.as_bytes());
        h.update_u8(cf.is_extern_c as u8);
        h.update_u8(cf.is_pub as u8);
        h.update_u8(cf.no_mangle as u8);
        h.update_u32(cf.ret.0);
        h.update_u64(cf.params.len() as u64);
        for p in &cf.params {
            h.update_u32(p.ty.0);
            h.update_u8(p.mode as u8);
        }
    }

    h.finish_hex()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_fips_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn target_identity_separates_cache_keys() {
        let linux = artha_ir::TargetSpec::linux_x86_64();
        let win = artha_ir::TargetSpec::from_triple("x86_64-pc-windows-msvc").unwrap();
        let mac_x64 = artha_ir::TargetSpec::from_triple("x86_64-apple-darwin").unwrap();
        let mac_arm = artha_ir::TargetSpec::from_triple("aarch64-apple-darwin").unwrap();
        let cflags = vec!["-O2".to_owned(), "-c".to_owned()];
        let p = Path::new("shim.c");
        let k_linux = native_shim_cache_key("artha_sys", &linux, &cflags, p, b"int x;", None);
        let k_win = native_shim_cache_key("artha_sys", &win, &cflags, p, b"int x;", None);
        let k_mac_x64 = native_shim_cache_key("artha_sys", &mac_x64, &cflags, p, b"int x;", None);
        let k_mac_arm = native_shim_cache_key("artha_sys", &mac_arm, &cflags, p, b"int x;", None);
        let all = [k_linux, k_win, k_mac_x64, k_mac_arm];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(all[i], all[j], "cache keys collided for indices {i} and {j}");
            }
        }
    }
}
