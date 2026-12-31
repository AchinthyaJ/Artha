# Cross-Platform Portability Architecture (`PORTABILITY.md`)

> **Status:** Step 1 (`Host and Target Abstraction`) **`IMPLEMENTED`** on `main`.
> **Currently supported host & target:** **`x86_64-unknown-linux-gnu` ONLY**.
> Windows (`x86_64-pc-windows-msvc`) and macOS (`x86_64-apple-darwin`, `aarch64-apple-darwin`) are **recognized** in `TargetSpec` solely as typed specifications; their codegen, C ABI lowering, linking, sanitizers, and stdlib adapters are **`DEFERRED`** (not yet implemented) and fail deterministically with explicit errors.
> Cross-references: [ARCHITECTURE.md](ARCHITECTURE.md), [CODEGEN.md](CODEGEN.md), [ABI.md](ABI.md), [STDLIB.md](STDLIB.md), [ROADMAP.md](ROADMAP.md), [DECISIONS.md](DECISIONS.md).

---

## 1. Host vs Target Separation (`crates/artha-ir/src/target.rs`)

`arthac` strictly distinguishes two non-interchangeable types:

| Type | Meaning | Example |
|---|---|---|
| `HostSpec` | Machine, OS, and ABI on which the `arthac` compiler binary executes | Linux `x86_64-unknown-linux-gnu` |
| `TargetSpec` | Architecture, OS, ABI, calling convention, object format, pointer width, endianness, data layout, and capabilities for which `arthac` emits code | Linux `x86_64-unknown-linux-gnu` (future: Windows `x86_64-pc-windows-msvc`, macOS `x86_64-apple-darwin`, `aarch64-apple-darwin`) |

- `HostSpec` and `TargetSpec` are distinct Rust types — a `HostSpec` cannot be silently passed where a `TargetSpec` is expected.
- `HostSpec::detect()` uses compile-time `cfg!` checks for the compiler binary's own platform.
- `HostSpec::default_target()` resolves the default target matching the host.
- `HostSpec::can_link_for(&target)` and `HostSpec::can_execute(&target)` explicitly enforce that native linking and execution require both matching platform identity and implemented target capabilities.
- Cross-compilation is **not** implemented in Step 1; attempting to compile or link for a non-Linux target fails immediately before lexing, parsing, or LLVM initialization.

---

## 2. Unified Target Specification

`TargetSpec` (in `crates/artha-ir/src/target.rs`, re-exported from `artha-ir` and `artha-driver`) centralizes:

- `triple`: canonical target triple string.
- `arch`: `TargetArch` (`X86_64`, `AArch64`).
- `os`: `TargetOs` (`Linux`, `Windows`, `MacOs`).
- `abi`: `TargetAbi` (`Gnu`, `Msvc`, `Darwin`).
- `calling_conv`: `CallingConv` (`SysVAmd64`, `Win64`, `Aapcs64Darwin`).
- `object_format`: `ObjectFormat` (`Elf`, `Coff`, `MachO`), including format-specific `validate_object_header(&[u8])`.
- `pointer_width`: `PointerWidth` (`W32`, `W64`).
- `endianness`: `Endianness` (`Little`, `Big`).
- `data_layout`: `Option<String>` — populated authoritatively from LLVM's `LLVMCreateTargetDataLayout` / `LLVMCopyStringRepOfTargetData` rather than duplicated in a hardcoded table.
- `cpu`, `features`, `unwind` (`UnwindMode`), `pic`.
- `artifacts()` -> `ArtifactConventions` (`obj_ext`, `exe_ext`, `static_lib_prefix`/`ext`, `shared_lib_prefix`/`ext`, `native_shim_suffix`).
- `capabilities()` -> `TargetCapabilities` (`supports_codegen`, `supports_linking`, `supports_c_abi`, `supports_sanitizers`).

### Capability Matrix (Step 1)

| Target Triple | Recognized | Object Format | Calling Conv | Codegen | Linking | C ABI | Sanitizers |
|---|---|---|---|---|---|---|---|
| `x86_64-unknown-linux-gnu` | Yes | ELF64 | SysV AMD64 | **Yes** | **Yes** | **Yes** | **Yes** |
| `x86_64-pc-windows-msvc` | Yes | COFF | Win64 | No | No | No | No |
| `x86_64-apple-darwin` | Yes | Mach-O 64 | SysV AMD64 (Darwin) | No | No | No | No |
| `aarch64-apple-darwin` | Yes | Mach-O 64 | AAPCS64 (Darwin) | No | No | No | No |
| All other / near-miss triples | No (`UnknownTarget`) | — | — | No | No | No | No |

### Deterministic Rejection

- `arthac --target=<triple>` accepts explicit triples; unimplemented or unknown triples fail with exit code `1` and emit **no** output file.
- Guard methods (`ensure_codegen_supported`, `ensure_c_abi_supported`, `ensure_linking_supported`, `ensure_sanitizers_supported`) are enforced both in `artha_driver::compile_file_with_target` and directly in `artha_cg_llvm::LlvmBackend::compile_unit_cgus_cached` and `artha_driver::platform::link_executable`.

---

## 3. LLVM & ABI Boundaries

- **Architecture-isolated LLVM initialization (`crates/artha-cg-llvm/src/sys.rs`):**
  - `init_target(TargetArch)` initializes only the required LLVM target backend (`X86_64` via `Once`). `AArch64` fails explicitly instead of silently initializing x86 or adding unused startup overhead.
  - `llvm_version()` queries the linked LLVM library once via `LLVMGetVersion` (no hardcoded `"llvm-23.1.5"` in cache keys or CLI output).
  - `LlvmTargetMachine::apply_to_module` sets target triple and LLVM's authoritative `DataLayout` string on every module.
- **Pointer-width parameterization (`crates/artha-sema/src/layout.rs`, `crates/artha-cg-llvm/src/lib.rs`):**
  - `LayoutCache::with_pointer_width(ptr_bytes)` parameterizes `isize`, `usize`, raw pointers, `Slice`, and `GrowArray` (defaulting to 8 bytes via `LayoutCache::new()`).
  - `llvm_type` and `lower_module` derive `isize`/`usize`/slice-length LLVM integer types from `target.pointer_width`.
- **ABI boundary (`crates/artha-cg-llvm/src/abi.rs`):**
  - `validate_target_for_codegen(target, sanitize)` gates backend entry before LLVM initialization or cache lookup.
  - `classify_fn_for_target(target, ...)` dispatches on `target.calling_conv`.
  - System V AMD64 (`crates/artha-cg-llvm/src/sysv.rs`) is preserved verbatim for `x86_64-unknown-linux-gnu`.
  - `CallingConv::Win64` and `CallingConv::Aapcs64Darwin` return explicit errors refusing to fall back to System V AMD64.
- **Host build-script guard (`crates/artha-cg-llvm/build.rs`):**
  - Reads `CARGO_CFG_TARGET_OS` / `CARGO_CFG_TARGET_ARCH`. Linux x86-64 LLVM discovery lives in `configure_linux`; unsupported host OS/arch combinations panic loudly during build rather than assuming `/usr/lib/libLLVM-23.so` and `libstdc++`.

---

## 4. Linker, Artifact & Cache Boundaries

- **Linker & artifact module (`crates/artha-driver/src/platform.rs`):**
  - Centralizes `default_output_path`, `temp_obj_path`, `temp_native_obj_path`, `resolve_native_shim`, `sanitize_flag_string`, `native_shim_cflags`, and `link_executable`.
  - `resolve_native_shim` checks `native/{name}.c` first (portable C library shims) and then `native/{name}_{suffix}.c` using `target.artifacts().native_shim_suffix`.
  - `link_executable` validates `target.ensure_linking_supported(host)` before dispatching by `target.os`.
  - Existing Linux `clang` + `mold` → `ld.lld` → `ld` integration is preserved inside `link_linux_elf`.
- **Content-addressed cache (`crates/artha-driver/src/cache.rs`):**
  - Cache directory resolution separates host OS conventions (`cache_dir_for_host(&host)`: `ARTHA_CACHE_DIR` override; Linux `XDG_CACHE_HOME` / `~/.cache/artha`; macOS `~/Library/Caches/artha`; Windows `%LOCALAPPDATA%\artha\cache`).
  - Cache keys bumped to `artha-cgu-v2` and `artha-native-v2`.
  - Both CGU and native shim keys hash the **full target identity** via `hash_target_identity`: `triple`, `arch`, `os`, `abi`, `calling_conv`, `object_format`, `pointer_width`, `endianness`, `data_layout`, `cpu`, `features`, `pic`, and `unwind`.
  - Fixed a bug where `native_shim_cache_key` previously hashed **host** `std::env::consts::ARCH`/`OS` and hardcoded `b"-O2 -fPIC -c -D_GNU_SOURCE"` instead of the **target** spec and explicit `cflags`.
  - `cgu_cache_key` now hashes the runtime `artha_cg_llvm::llvm_version()` rather than hardcoded `b"llvm-23.1.5-c-api"`.
  - Cached object validation uses `load_valid_obj(path, target)` → `target.object_format.validate_object_header(&bytes)` (validating ELF64, COFF, or Mach-O headers per target and evicting corrupt/mismatched entries).

---

## 5. Standard Library Portability Audit

### Layer Classification

| Category | Modules / Functions | Notes |
|---|---|---|
| **Completely platform-independent** | `artha.core.*`, `artha.bytes`, `artha.parse`, `artha.regex`, `artha.json`, `artha.toml`, `artha.string` (UTF-8 ops), pure math logic | Zero OS assumptions; `artha.core` remains freestanding |
| **Portable via standard C / libraries** | `stdlib/native/artha_compress.c` (zlib), `artha_crypto.c` (OpenSSL), `artha_tls.c` (OpenSSL), `artha_sys.h` pure data structs (`ArthaStat`, `ArthaDateTime`, `ArthaProcResult`) & UTC calendar helpers, `artha.alloc.{box,vec}` (`malloc`/`realloc`/`free`) | Only need target library discovery / link names on Windows (e.g. `zlib.lib` / `libssl.lib` vs `-lz` / `-lssl`) |
| **POSIX-common (Linux & macOS)** | `fd_open`/`close`/`read`/`write`/`seek`/`truncate`/`stat`, `dir_open`/`next`/`close`, `fs_stat`/`lstat`/`mkdir`/`rmdir`/`unlink`/`rename`/`symlink`/`readlink`/`chmod`/`realpath`/`getcwd`/`chdir`, `pthread_*`, BSD sockets, `poll`, `clock_gettime` | Subtle OS differences: `CLOCK_MONOTONIC` value differs (Linux `1` vs macOS `6`); macOS lacks `pipe2`/`mkostemp`/`MSG_NOSIGNAL` (use `pipe`+`fcntl`, `mkstemp`+`fcntl`, `SO_NOSIGPIPE`) |
| **OS-specific (Linux only today)** | `stdlib/native/artha_sys_linux.c`: `/proc/self/cmdline`, `pipe2(..., O_CLOEXEC)`, `mkostemp(..., O_CLOEXEC)`, `MSG_NOSIGNAL`, `fork`/`execve`/`waitpid`, `int32_t fd` handle contract, POSIX signals (`artha_proc_kill`) | Windows requires `GetCommandLineW`, `CreateProcessW`, `HANDLE`/`SOCKET` (64-bit), Winsock2, `SRWLOCK`/`CONDITION_VARIABLE`, UTF-16 path conversion |
| **Architecture-specific** | `__atomic_*` builtins in `artha_sys_linux.c:1382-1413` | GCC/Clang builtins; MSVC requires `_Interlocked*` or C11 `<stdatomic.h>` |

### Remaining Platform-Specific Code (Intentionally Left for Future Steps)

| Location | Assumption | Target Step |
|---|---|---|
| `stdlib/artha/time.artha:8-15,87,94` | Direct `extern "C" clock_gettime` with Linux `CLOCK_MONOTONIC = 1` and `struct timespec { i64, i64 }` | Windows/macOS stdlib step |
| `stdlib/artha/std/time.artha:3-15` | Same Linux `CLOCK_MONOTONIC = 1` shortcut | Windows/macOS stdlib step |
| `stdlib/artha/collections.artha:8-20,39-41` | Direct `clock_gettime(1, ...)` and `getpid()` | Windows/macOS stdlib step |
| `stdlib/artha/path.artha:10,34,132-145` | Hardcoded `/` separator (`47u8`); no Windows drive letters (`C:\`) or UNC paths | Windows stdlib step |
| `stdlib/artha/sys/mod.artha:6-7` | Unconditional `#[link(name = "pthread")]` | Conditional/platform link attrs |
| `stdlib/artha/math.artha:7` | Unconditional `#[link(name = "m")]` (Windows uses UCRT) | Conditional/platform link attrs |
| `stdlib/native/artha_sys.h` | `int32_t fd` (cannot hold 64-bit Windows `SOCKET`/`HANDLE` without handle table) and POSIX mode/signal params | Pre-Windows ABI revision |
| `stdlib/native/artha_sys_linux.c` | Monolithic 1,414-line Linux shim | Split per subsystem + add OS adapters |
| `crates/artha-driver/src/timings.rs` | `struct rusage` layout guarded by `#[cfg(all(target_os = "linux", target_arch = "x86_64"))]` | Add Windows/macOS RSS queries later |
| `crates/artha-driver/tests/stdlib_expansion.rs:169,204` | POSIX `/tmp/...` path expectations | Platform-guarded path tests |
| `examples/{diag_reporter,file_tool,proc_supervisor,zip_util}.artha` | Hardcoded `/tmp` and `/bin/echo` | Cross-platform example helpers |
| `scripts/{package_release,test_compat}.sh` | POSIX shell packaging/testing for `x86_64-unknown-linux-gnu` | Add Windows/macOS packaging |
| `crates/artha-cg-llvm/src/lib.rs` (`Print`) | Uses `%lld`/`%llu` for `isize`/`usize` (64-bit assumption; fine on LP64 & LLP64, needs adjustment for 32-bit targets) | 32-bit target step |

---

## 6. Cross-Platform CI Foundations

- `.github/workflows/ci.yml` executes the **mandatory Linux `x86_64` job** (`cargo test --workspace --offline`, release build, unsupported-target rejection checks, SysV ABI under ASan+UBSan, all 6 acceptance examples).
- **No placeholder jobs** claim Windows or macOS pass without actually building and executing Artha binaries on those OSes.
- Planned future runners (documented in `.github/workflows/ci.yml` comments):
  - `windows-x86_64` (`runs-on: windows-latest`) — MSVC / `lld-link`, Win64 C ABI suite, `artha_sys_windows.c`.
  - `macos-x86_64` (`runs-on: macos-15-intel`) — Homebrew LLVM, Mach-O `ld64`, Darwin x86-64 ABI suite, `artha_sys_macos.c`.
  - `macos-aarch64` (`runs-on: macos-15`) — Homebrew LLVM, AArch64 LLVM backend, Apple AAPCS64 ABI suite, `artha_sys_macos.c`.

---

## 7. Prerequisites for Step 2: Native Windows x86-64 Compiler Support

1. **Host LLVM discovery (`crates/artha-cg-llvm/build.rs`):** Add `windows` / `x86_64` configuration locating prebuilt LLVM 23 headers and import/static libraries (`LLVM-C.lib` or static LLVM libs + Windows system libs).
2. **Microsoft x64 calling convention (`crates/artha-cg-llvm/src/win64.rs`):** Implement exact Win64 C ABI classification in `abi.rs` (4 GPR `rcx`/`rdx`/`r8`/`r9` + 4 XMM `xmm0`–`xmm3` positional slots, 32-byte shadow space, indirect passing/returning for aggregates whose size is not 1/2/4/8 bytes, `sret` in `rcx` or `rdx` for methods). Verify bidirectionally with `clang-cl`/`cl.exe` under a new `tests/abi/` Win64 suite.
3. **MSVC / `lld-link` platform linker (`crates/artha-driver/src/platform.rs`):** Implement `link_windows_coff` using `lld-link` or `clang` targeting `x86_64-pc-windows-msvc`, emitting `.obj`/`.exe`, compiling native shims without `-D_GNU_SOURCE`/`-fPIC`, and linking UCRT/Winsock2 (`ws2_32.lib`) instead of `-lpthread`/`-lm`.
4. **Opaque handle revision for `stdlib/native/artha_sys.h`:** Replace raw `int32_t fd` (or back it with a thread-safe handle table inside `artha_sys_windows.c`) so 64-bit `HANDLE`/`SOCKET` values are never truncated; split `artha_sys_windows.c` cleanly with UTF-16 conversion, `CreateProcessW`, `SRWLOCK`/`CONDITION_VARIABLE`, Winsock2, and MSVC-compatible atomics.
5. **Conditional platform link attributes & stdlib adapters:** Support OS-conditional `#[link(...)]` (or remove unconditional `-lpthread`/`-lm` from `sys/mod.artha`/`math.artha`), route `time.artha`/`collections.artha` through `artha_sys`, and add Windows separator/drive/UNC handling in `path.artha`.
6. **Runtime `artha.driver` host hooks:** Implement Windows `GetProcessMemoryInfo` in `timings.rs` if RSS reporting is needed on Windows hosts.
7. **Enable `windows-x86_64` in `.github/workflows/ci.yml`** only once all tests, Win64 ABI tests, and acceptance examples execute green on `windows-latest`.
