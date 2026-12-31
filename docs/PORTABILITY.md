# Cross-Platform Portability Architecture (`PORTABILITY.md`)

> **Status:** Step 1 (`Host/Target Abstraction`) **`IMPLEMENTED`**. Step 2 (`Minimal Win64`) **`VERIFIED`** ([52932217911](https://github.com/AchinthyaJ/Artha/actions/runs/52932217911)). Step 3 (`Win64 C ABI`) **`VERIFIED`** ([52934541605](https://github.com/AchinthyaJ/Artha/actions/runs/52934541605)). Step 4A (`Resources/FS/Path/IO`) **`VERIFIED`** ([52937336480](https://github.com/AchinthyaJ/Artha/actions/runs/52937336480)). Step 4B (`Time/Env/Process`) **`VERIFIED`** ([52939072665](https://github.com/AchinthyaJ/Artha/actions/runs/52939072665)). Step 4B.1 (`Process Hardening`) **`VERIFIED`** ([52946223990](https://github.com/AchinthyaJ/Artha/actions/runs/52946223990)). Step 4C (`Winsock2 Networking`) **`VERIFIED`** ([52959391633](https://github.com/AchinthyaJ/Artha/actions/runs/52959391633)). Steps 4D/4E/4F (`Win32 Threads/Sync/Atomics`, `zlib/OpenSSL Compress/Crypto/TLS`, `Windows --sanitize=address`) **`IMPLEMENTED & VERIFIED`** on `windows-latest` CI ([52969558023](https://github.com/AchinthyaJ/Artha/actions/runs/52969558023), branch `portability/win64-step4d`, not yet merged into `main`).
> **Verified hosts & targets:** **`x86_64-unknown-linux-gnu`** (full pipeline + stdlib + ASan/UBSan/TSan) and **`x86_64-pc-windows-msvc`** (LLVM 23.1.5, full scalar + `#[repr(C)]` Win64 C ABI, `ArthaResource` handles, `artha.fs`, `artha.path`, `artha.io`, `artha.time`, `artha.std.time`, `artha.collections`, `artha.process`, `artha.net` / Winsock2, `artha.thread` / Win32, `artha.math`, `artha.compress` / zlib 1.4, `artha.crypto` / OpenSSL 3.6.5, `artha.tls` / 64-bit BIO + Windows `ROOT` store, `--sanitize=address`, and 5 of 6 `examples/*.artha`: `file_tool`, `config_proc`, `tcp_echo_server`, `zip_util`, `diag_reporter`).
> **Unsupported / Deferred:** Windows `--sanitize=undefined` and `--sanitize=thread` (explicitly rejected), Windows variadic user FFI, cross-compilation from Linux, macOS (`x86_64-apple-darwin`, `aarch64-apple-darwin`). Note: `examples/proc_supervisor.artha` uses POSIX `/bin/echo` & `/bin/sleep` fixtures and remains Linux-only (`win_time_proc_acceptance.artha` covers Windows self-spawned supervision).
> **Process-tree containment note (Linux):** On Linux, `artha_proc_kill_res(..., process_group=1)` uses `SIGSTOP` + `/proc/<pid>/stat` PPid descendant enumeration. That is **best-effort** and MUST NOT be advertised as guaranteed replay or sandbox isolation (a short-lived process can reparent or race `/proc` scanning before `SIGSTOP` completes). Windows uses Job Objects (`CREATE_SUSPENDED` + `KILL_ON_JOB_CLOSE` + `TerminateJobObject`).
> Cross-references: [ARCHITECTURE.md](ARCHITECTURE.md), [CODEGEN.md](CODEGEN.md), [ABI.md](ABI.md), [STDLIB.md](STDLIB.md), [TESTING.md](TESTING.md), [ROADMAP.md](ROADMAP.md), [DECISIONS.md](DECISIONS.md).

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

### Capability Matrix (Step 4F — Windows Complete)

| Target Triple | Status | Object Format | Calling Conv | C ABI (Scalar + Agg) | FS / Path / IO | Time / Env / Process | Net (TCP/UDP/Poll) | Thread / Sync / Atomics | Compress / Crypto / TLS | Sanitizers |
|---|---|---|---|---|---|---|---|---|---|---|
| `x86_64-unknown-linux-gnu` | **Verified** | ELF64 | SysV AMD64 | Yes | Yes (`artha_fs_linux.c`) | Yes (`artha_proc_linux.c`) | Yes (`artha_net_linux.c`) | Yes (`artha_sys_linux.c`) | Yes (`zlib`, OpenSSL) | ASan, UBSan, TSan |
| `x86_64-pc-windows-msvc` | **Verified (Step 4F)** (`run 52969558023`) | COFF (`0x8664`) | Win64 (`win64.rs`) | Yes (`#[repr(C)]`) | Yes (`artha_fs_windows.c`) | Yes (`artha_proc_windows.c` + Job Objects) | Yes (`artha_net_windows.c` + `-lws2_32`) | **Yes (`artha_sys_windows.c`, Win32)** | **Yes (zlib 1.4, OpenSSL 3.6.5, Win32 `ROOT` store)** | **ASan only** (`--sanitize=address`; UBSan/TSan rejected) |
| `x86_64-apple-darwin` | Unsupported | Mach-O 64 | SysV AMD64 (Darwin) | No | No | No | No | No | No | No |
| `aarch64-apple-darwin` | Unsupported | Mach-O 64 | AAPCS64 (Darwin) | No | No | No | No | No | No | No |
| All other / near-miss triples | Rejected (`UnknownTarget`) | — | — | No | No | No | No | No | No | No |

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
  - Microsoft x64 (`crates/artha-cg-llvm/src/win64.rs`) implements the official Win64 rules without touching `sysv.rs`: aggregates of size `{1, 2, 4, 8}` pass/return as GPR integers (including float structs like `F4` and `Vec2f`), aggregates of any other non-zero size pass via `PassAbi::IndirectPtr` (plain `ptr align A` to a caller-owned copy, **no** `byval` attribute) and return via `PassAbi::IndirectSret` (`ptr sret(%T) align A` in `rcx`). Non-`#[repr(C)]` structs, zero-sized types, tagged payload enums, `Slice`, and `GrowArray` are explicitly rejected on `extern "C"` boundaries. LLP64 note: Artha exposes explicit fixed-width integers (`i32`, `i64`) and pointer-width `isize`/`usize` (64-bit on `x86_64`), matching MSVC `int32_t`, `int64_t`, `ptrdiff_t`, and `size_t` with no ambiguous `c_long`.
  - `CallingConv::Aapcs64Darwin` returns an explicit error refusing to fall back to System V AMD64.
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

- `.github/workflows/ci.yml` defines two executable jobs on `main`, `portability/**`, and PRs:
  - `linux-x86_64` (`ubuntu-24.04`) — **mandatory & verified**: full workspace test suite, release build, cross-compile/unsupported-target rejection, SysV ABI under ASan+UBSan, all 6 acceptance examples.
  - `windows-x86_64` (`windows-latest`) — **mandatory & verified** (`run 52933560536`): installs pinned official LLVM `23.1.5` dev archive (`LLVM-C.lib` + `LLVM-C.dll` + `clang.exe` + `clang-cl.exe`, SHA-256 verified), builds `arthac.exe`, validates `--version`/`--smoke-llvm` and COFF `0x8664` headers (path with spaces), runs `tests/windows/*.artha` (`dev` & `o3`) against `win_core_ref.c`, runs the bidirectional `tests/abi/win64_abi_{artha.artha,c.c}` suite against both `clang-cl` (`dev` & `o3`) and native MSVC `cl.exe`/`link.exe` (`o3`), probes sanitizer runtime availability (found `asan_interface.h`, `hwasan_interface.h`, `clang_rt.asan_dynamic_runtime_thunk-x86_64.lib`; `--sanitize` remains disabled pending integration), verifies explicit rejection of `artha.fs`, non-`#[repr(C)]` struct, zero-sized struct, `Slice[i32]`, payload enum, `--sanitize`, and macOS, runs Windows-applicable Rust tests, and uploads `arthac.exe` + `LLVM-C.dll`.
- Planned future runners (not yet enabled): `macos-x86_64` (`macos-15-intel`), `macos-aarch64` (`macos-15`).

---

## 7. Windows x86-64 Build Instructions (Step 2)

### Prerequisites
- Rust `1.98.1` (`x86_64-pc-windows-msvc` toolchain)
- Visual Studio Build Tools (MSVC + Windows SDK + UCRT + `legacy_stdio_definitions.lib`)
- Official LLVM **23.1.5** Windows x64 **developer archive** (`clang+llvm-23.1.5-x86_64-pc-windows-msvc.tar.zst`, `sha256:b2be33385ddc86e83511417a060de927ae8b09d1f3017cc3cdce5c73cd5029d7`; decompress with `zstd.exe -d --long=30`). **Note:** Verified on `windows-latest` CI that `LLVM-23.1.5-win64.msi` omits `include\llvm-c\Core.h` and therefore cannot build `arthac.exe`. The extracted archive (e.g. `C:\Program Files\LLVM`) provides:
  - `include\llvm-c\Core.h`
  - `lib\LLVM-C.lib` (import library; **no `llvm-config.exe` required** for dynamic linking!)
  - `bin\LLVM-C.dll` (runtime DLL — must be on `PATH` or copied next to `arthac.exe`)
  - `bin\clang.exe` and `bin\lld-link.exe`
  *(Static linking via `ARTHA_LLVM_STATIC=1` requires a build that includes `llvm-config.exe`, e.g., built from source or community dev builds.)*

### Build & Run (PowerShell)
```powershell
$env:ARTHA_LLVM_PREFIX = "C:\Program Files\LLVM"
cargo build --release --locked -p artha-cli
Copy-Item "$env:ARTHA_LLVM_PREFIX\bin\LLVM-C.dll" "target\release\LLVM-C.dll" -Force
.\target\release\arthac.exe --version
.\target\release\arthac.exe --smoke-llvm
.\target\release\arthac.exe tests\windows\hello_win.artha --opt=o3 --verify-ir -o hello.exe
.\hello.exe
```

### Environment Variables
| Variable | Purpose |
|---|---|
| `ARTHA_LLVM_PREFIX` | Root of LLVM installation (e.g. `C:\Program Files\LLVM`; spaces supported) |
| `ARTHA_CLANG` | Explicit path to `clang.exe` used for Windows PE/COFF linking |
| `ARTHA_LLVM_STATIC` | Optional static LLVM link (`1`; requires `llvm-config.exe`) |
| `ARTHA_CACHE_DIR` | Override default `%LOCALAPPDATA%\artha\cache` directory |
| `ARTHA_NO_CACHE` | Disable disk caching (`1`) |

### Step 4A Status & Deferred Subsystems
- **Step 4A (COMPLETE & VERIFIED):** Portable 16-byte tagged `ArthaResource` handle (`raw: uint64_t`, `kind: uint32_t`, `flags: uint32_t`; invalid sentinel `UINT64_MAX`, borrowed standard streams, reset-on-close). Native shims split into `artha_fs` (`artha_fs_linux.c` / `artha_fs_windows.c`, no `pthread`) and `artha_sys` (`artha_sys_linux.c` + `pthread`). Verified on `windows-latest` CI ([run 52937336480](https://github.com/AchinthyaJ/Artha/actions/runs/52937336480)) in `dev` and `o3`, including `win_fs_io_acceptance.artha` (`symlink_tests=passed`), `file_tool_win.artha`, and explicit rejection of `artha.net`, `artha.process`, and `artha.thread`.
- **Windows permission & atomic replacement semantics:**
  - `set_permissions` / `artha_fs_chmod` maps only Windows' coarse `FILE_ATTRIBUTE_READONLY` flag (`(mode & 0222) == 0`); POSIX `rwx`/owner/group bits do not exist.
  - `atomic_write` / `artha_fs_rename` uses `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` for atomic same-volume replacement (cross-volume moves fail with `ARTHA_ERR_IO` rather than silently copying).
  - `artha_res_from_posix_fd` returns `ARTHA_ERR_UNSUPPORTED` on Windows so CRT integer fds are never confused with Win32 `HANDLE`s.
  - Long paths (`>= 240` UTF-16 code units) automatically gain `\\?\` / `\\?\UNC\` prefixes for native `*W` Win32 calls.
- **Windows ASan probe (run `52937336480`):** LLVM `23.1.5` Windows archive ships `clang_rt.asan_dynamic-x86_64.lib`, `clang_rt.asan_dynamic-x86_64.dll`, and runtime thunks. Compiling/linking a C heap-overflow probe succeeded with `clang.exe --target=x86_64-pc-windows-msvc -fsanitize=address`, and execution exited with `-1073741515` (`0xC0000135`, `STATUS_DLL_NOT_FOUND`) because the ASan DLL directory was not on `PATH` / copied next to the executable. Artha `--sanitize` remains disabled on Windows (`supports_sanitizers = false`); **no Windows sanitizer coverage is claimed**.
### Step 4B / 4B.1 Status & Process Semantics
- **Step 4B & 4B.1 (COMPLETE & VERIFIED):** Split `artha.sys.proc` (`artha_proc_{linux,windows}.c`, no `pthread`) from `artha.sys` (`artha_sys` + `pthread`). Verified on `windows-latest` CI ([run 52946223990](https://github.com/AchinthyaJ/Artha/actions/runs/52946223990)).
  - **Windows process-tree containment:** Each child is created `CREATE_SUSPENDED`, assigned to a dedicated Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), and resumed. `kill_group` calls `TerminateJobObject` and **never** falls back to single-child `TerminateProcess`; if Job Object creation/assignment fails, `spawn` fails explicitly (`ARTHA_ERR_UNSUPPORTED` / OS error) and cleans up.
  - **Windows handle inheritance:** Restricted via `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` + `EXTENDED_STARTUPINFO_PRESENT` (only explicitly deduplicated, inheritable std/pipe handles; safe under concurrent multi-threaded spawns).
  - **Windows argv/env/cwd:** Rejects `"` in executable path; uses Microsoft's exact `CommandLineToArgvW` inverse quoting; sorts custom Unicode environment blocks case-insensitively with `CompareStringOrdinal` (and validates non-empty key + `=`); normalizes `cwd` and adds `\\?\` for long paths.
  - **Linux process-tree containment:** Because spawned children call `setpgid(0, 0)`, `kill_group` pauses the root with `SIGSTOP`, collects descendants from `/proc/<pid>/stat`, and signals both process groups and descendants (zero environment pollution).
  - **Deadlock-free pipe draining:** `Child.read_output()` calls `artha_proc_drain_pipes` (`poll()` on Linux, `PeekNamedPipe()` on Windows).
  - **Resource isolation:** `artha_res_close` rejects `ARTHA_RES_PROCESS`; process handles must be closed via `artha_proc_close_res` (which closes `hJob` + `hProcess` and frees `ArthaWinProc`).
- **Step 4C+ (Deferred until approved):** Windows threading (`SRWLOCK`/`CONDITION_VARIABLE`), networking (`Winsock2`), Windows ASan driver/DLL integration, and macOS backends.
