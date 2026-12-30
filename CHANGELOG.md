# Changelog

All notable changes to Artha are documented in this file.

## [v0.3.0] - 2026-12-30

### Added
- **Comprehensive standard library (15+ modules):** `artha.fs`, `artha.io`, `artha.string`, `artha.path`, `artha.collections` (`Vec`, `HashMapU64`, `HashMapI64`, `HashMapStr`, `HashSetU64`, `HashSetStr`, `Deque`, `Queue`, `Stack`, `BinaryHeapI64`, keyed SipHash-2-4), `artha.json`, `artha.toml`, `artha.regex`, `artha.process`, `artha.time`, `artha.net`, `artha.tls`, `artha.thread`, `artha.crypto`, `artha.compress`, `artha.math`, `artha.parse`, and `artha.sys` with cross-platform `stdlib/native/artha_sys.h` C ABI.
- **Compiler & syntax features:**
  - Prefix `try expr` error propagation on `Result[T, E]` and `Option[T]` with deterministic local `Drop`.
  - Value-producing `match(expr):` expressions.
  - Module-scoped symbol tables, aliases (`import foo as bar`), selective imports (`import foo (a, b as c)`), and ambiguity checks.
  - Attributes `#[link(name = "...")]`, `#[link(native = "...")]`, and `#[unsafe_send]`.
  - Intrinsics `is_send::[T]()` and `unsafe { fn_addr(name) }`.
  - Standalone interpolated `str` values (`str msg = "hi {name}"`) and UTF-8 helpers.
  - Sanitizers (`--sanitize=address|undefined|thread`).
  - Transitive HIR reachability & dead-code elimination with dense `FuncId` remapping and selective native/system linking.
  - Content-addressed FIPS 180-4 SHA-256 disk cache for native C shim `.o` and LLVM CGU `.o` artifacts (`--no-cache`, `ARTHA_NO_CACHE=1`, `ARTHA_CACHE_DIR`), ELF64 validation, corrupt-entry recovery, and cache counters in `--timings` / `--timings-json`.
- **Examples & docs:** 6 acceptance apps under `examples/`, [docs/STDLIB_REFERENCE.md](docs/STDLIB_REFERENCE.md), updated [docs/SPEC.md](docs/SPEC.md), [README.md](README.md), and [docs/PERFORMANCE.md](docs/PERFORMANCE.md).
- **Tests:** `safety_regressions.rs` (all 7 safety defects + DCE), `cache_correctness.rs`, and `stdlib_expansion.rs`.

### Changed / Optimized
- `arthac --version` and `--help` now read `env!("CARGO_PKG_VERSION")` directly.
- `artha.time` (`Instant`/`SystemTime`) and `artha.collections` (`SipKey.seeded`) invoke libc `clock_gettime`/`getpid` directly, avoiding compiling `artha_sys_linux.c` (~241 ms saved on cold builds).
- Bulk pointer copies and fast paths across `StringBuilder`, `HashMapU64`/`HashMapStr` (`with_capacity`, `realloc(0)` for uninspected arrays), `artha.json` (zero-alloc inline `i64` parsing, unescaped run bulk copy, arena pre-reservation), `artha.fs::read_bytes` (direct read into output buffer), and `BufReader`.
- CGU heuristic keeps `k = 1` when `n_def < 32 || total_insts < 4000`.
- Added `libssl-dev` to `.github/workflows/release.yml` so `artha.crypto`/`artha.tls` tests build cleanly in release CI.

### Fixed
- Payload-enum `match` double-free, rvalue `match` scrutinee leak, owned temporary `let` argument leak, multi-CGU libc `rename` symbol hijack, `ExtractEnumField` `load void` on ZST enum payloads, duplicate `extern "C"` visibility (`E0603`), and `ChannelI64.from_raw_cloned` data race (verified under ASan/LSan and TSan).

## [v0.2.0] - 2026-12-25

- First portable `x86-64` Linux release of the native LLVM 23 C API compiler (`arthac`) with ADR-017 type-first syntax, MVS safety checks, monomorphized generics, parallel multi-CGU codegen, and SysV AMD64 C interop.

## [v0.1-legacy]

- Historical bytecode VM preserved on git branch `legacy-v0.1` and tag `v0.1-legacy` (`5355e21`).
