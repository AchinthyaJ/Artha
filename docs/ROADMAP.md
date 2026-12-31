# Development Roadmap (`ROADMAP.md`)

> **December 23, 2026** · This roadmap preserves historical milestone scopes and test counts.
> **Active migration** · `ACCEPTED` ADR-017 supersedes ADR-016 and ADR-007. The native build includes the `IMPLEMENTED` hosted subset from ADR-018. Use [SPEC.md](SPEC.md) for current syntax.

> **Execution priorities:** Day-1 `--timings` profiling, **early vertical integration** (minimal native executable through all 12 stages before expanding language surface), bounded parser/resource limits, proven-only LLVM alias attributes, expanded SysV AMD64 bidirectional ABI testing, and **smaller correct implementation over unsound deadlines**.
> Cross-references: [AGENTS.md](../AGENTS.md), [ARCHITECTURE.md](ARCHITECTURE.md), [CODEGEN.md](CODEGEN.md), [BENCHMARKS.md](BENCHMARKS.md), [DECISIONS.md](DECISIONS.md).

---

## Milestone 1: Dec 23–29, 2026 — Functional Native Compiler Prototype

**Essential scope ONLY** (single-threaded, zero external Cargo deps, direct `libLLVM-23.so` C API per `ADR-004`, `panic=abort` per `ADR-014`):
- **Syntax (`ADR-007`):** `fn name`, `return`, `[T]` generic params, `::[T]` explicit generic args, `i32` default int literal, optional cond parens, mandatory braces; primitives (`i32`, `i64`, `u8`, `u32`, `u64`, `usize`, `f32`, `f64`, `bool`, `()`), `let`/`let mut`/`const`, ops, `if`/`elif`/`else`, `while`, `loop`, `for i in a..b`, `break`/`continue`, `struct`, `enum` + `match`, fixed arrays `[T; N]`, raw ptrs + `unsafe`, `extern "C"`, basic multi-file `import`.
- **Generics (`ADR-012`):** Minimal demand-driven, canonical-deduplicated monomorphization for generic functions & structs (`Box[T]`, `Vec[T]`, `Option[T]`).
- **Safety (`ADR-006` Option B):** Definite-init, explicit `move` + use-after-move (`E0401`), `let`/`inout`/`sink` conventions, basic Law of Exclusivity (`E0412`), non-escaping `Slice[T]`/`MutSlice[T]`/`Str` (`E0410`/`E0411`), `unsafe` gating, bounds checks & div-by-zero trap.
- **Backend (`ADR-004`):** `artha-cg-llvm` handwritten FFI shim linking `/usr/lib/libLLVM.so.23.1` (verified 2026-12-23!), `LLVMVerifyModule`, ELF64 `.o` emission, linked via `mold 3.0.0`.
- **Minimal libs:** `core` (primitives, `Option`/`Result`, `core.ptr`/`mem`, `Slice`/`MutSlice`/`Str`), `alloc` (`Box[T]`, `Vec[T]` via `malloc`/`free`), `std.io` (`print_i64`, `print_str`), `std.time` (`monotonic_ns`).

**Explicitly `DEFERRED` out of Dec 29:** Cranelift (`artha-cg-clif`), erased generics / layout-level sharing, optional hosted unwinding, `Send`/`Sync` & threads, `comptime`, incremental cache, parallel compilation, SIMD intrinsics, DWARF debug info, `HashMap`/FS/net, REPL, package manager, self-hosting.

| Deliverable | Dependencies | Acceptance Criteria | Validation |
|---|---|---|---|
| 6-crate workspace + `.cargo/config.toml` (`mold`) + Day-1 `--timings` + `artha-cg-llvm` smoke link | Plan approval | `IMPLEMENTED` (`b0fd9d3`): links `libLLVM-23.so` offline (0 external crates); `getrusage` timings work | Passed |
| **Early vertical slice** (all 12 stages -> native ELF64 executable!) | Workspace | `IMPLEMENTED` (`3a01f1d`): scalars, control flow, `extern "C"`, `inout` exclusivity, `verify_function`, `LLVMVerifyModule` | 11/11 tests + `rustc` diff |
| Structs (`repr(C)`/`repr(artha)`), `LayoutCache`, `E0072`, SysV AMD64 bidirectional C ABI | Vertical slice | `IMPLEMENTED` (`9917d81`): exact psABI §3.2.3 classification, register spills, `sret`/`byval`, ASan/UBSan clean | 14/14 tests + `clang -O2` |
| Python-style syntax (`ADR-016`), safe `print`/`println`, `Dev` overflow/shift traps, `[T; N]`, `enum`/`match`, `Slice[T]`/`MutSlice[T]` | Structs/ABI | `IMPLEMENTED` (`cd75f7c`): exhaustive `match` (`E0510`), non-escaping views (`E0410`/`E0411`/`E0384`), bounds traps | 20/20 tests |
| Raw pointers (`*p`, `addr_of`/`addr_of_mut`, `add`/`offset`, casts), unified `struct`/`enum`/array cycle check (`E0072`), saturating `float as int`, `MIN` literals, `s.arr[i] = v` | Enums/slices | `IMPLEMENTED` (`0eae925`): masked `LLVMConstInt`, `extern "C"` payload-enum/slice guard (`E0099`) | 23/23 tests |
| Inherent `impl` (`self`/`inout self`/`sink self`, `Self`), deterministic `Drop` (drop flags, nested struct fields), explicit `move` (`E0401`) | Raw pointers | `IMPLEMENTED` (`7c50cd3`): reverse-order drop, conditional moves, loop `break`/`continue`, `E0040`/`E0185`/`E0099` | 26/26 tests |
| Demand-driven canonical-deduplicated generics (`[T]`, `::[T]`, `impl[T]`), `size_of::[T]()`/`align_of::[T]()` | `impl` / `Drop` | `IMPLEMENTED` (`0a28d2c`): `MAX_MONO_DEPTH = 128` (`E0275`), `Box[T]`/`Vec[T]`/`Option[T]` w/ `Drop`, call-site `byval`/`sret` fix | 28/28 tests |
| Multi-file `import` + minimal `stdlib/` (`core/option`, `alloc/box`, `alloc/vec`, `std/time`) | Generics | `IMPLEMENTED`: `Ast::merge_from`, circular/extern-C dedup, `E0030`/`E0428`, zero mandatory runtime | 30/30 tests |
| `artha-syntax` (SourceMap, SoA lexer w/ `::`, Pratt parser w/ `[T]`/`::[T]`/opt parens, arena AST, `Symbol(u32)`) | Workspace | Zero panics on malformed/fuzz inputs | Lexer/parser + stress tests |
| `artha-sema` (resolve, local bidirectional typecheck w/ `i32` default & `TypeFlags`, HIR, MVS Option B checks) | `artha-syntax` | Passes positive & negative UI tests (`E0308`, `E0401`, `E0410`–`E0412`) | `tests/ui/` harness |
| `artha-ir` (`AIR` SSA CFG, `PreSsa`→`Ssa` drop elaboration, demand-driven mono dedup, `verify_function`) | `artha-sema` | 100% verifier pass; `--emit-air` readable | IR golden + negative verifier tests |
| `artha-cg-llvm` + `artha-driver` (`mold`) + `artha-cli` + minimal `core`/`alloc`/`std.io` | `artha-ir` | Native ELF64 binaries on `x86_64-unknown-linux-gnu`; `LLVMVerifyModule` green | 10+ differential tests vs `rustc` + `clang` ABI suite |

**Risks & mitigations:**
- *7-day schedule tightness:* If conditional drop flags slip, initially support unconditional scope-exit drops and reject conditional non-`Copy` moves with an explicit error diagnostic (never miscompile!).
- *Generic interface bounds complexity:* Dec 29 prototype supports unconstrained generic structs/fns (`Box[T]`, `Vec[T]`, `identity[T]`) first; full user-defined `interface` bounds land immediately in Milestone 2/3 if tight!

---

## Milestone 2: Dec 30, 2026 – Jan 5, 2027 — Dual-Track Benchmarking & Perf Infrastructure

**Dependencies:** Milestone 1 green.

| Deliverable | Acceptance Criteria | Validation |
|---|---|---|
| Compiler `--timings` profiler (wall/CPU/RSS via `getrusage`, JSONL, raw vs dedup mono counts) | Sums match wall clock within 2% | Cross-check vs `/usr/bin/time -v` |
| `benchmarks/run.py` implementing **Track A (Cargo default)** & **Track B (controlled `rustc`)** (`ADR-015`) | `IMPLEMENTED` (B1, B2 10K, B6, B9): SHA-256 parity, warmups, JSONL, LLVM 23.1.5 vs 22.1.8 delta, CPU/gov | Clean end-to-end JSONL reports |
| Paired workloads: B1 (`nbody_primes`), B2 (`multimod_50k`, 10K→50K), B6 (`datastructs` + `HashMap`), B9 (`voxel_bench` kernel) | Identical algorithms, safety checks, exact stdout checksums | Checksum parity vs `rustc` |
| Initial LLVM pass matrix sweep (`--llvm-passes=o0|lean|o2|o3`) & dev compile latency measurement | Quantifies LLVM startup/dev cost (decides whether Cranelift stays deferred!) | Raw Pareto table |

---

## Milestone 3: Jan 6–12, 2027 — Measured Compilation Bottleneck Optimization

**Dependencies:** Milestone 2 `--timings` hotspots. **Optimize strictly by measured wall-time share!**
1. `AIR` optimizations (const-prop/DCE/loop-range BCE/small inlining/SROA) to shrink IR fed to LLVM 23.
2. LLVM New Pass Manager tuning (`lean` vs `o2` vs `o3`) validating ≤ 1.01× runtime parity at every step.
3. Phase parallelism (file-parallel lex/parse/decl, fn-parallel sema/AIR, balanced CGU-parallel thread-local `LlvmContext` across 12 cores). *Status:* parallel multi-CGU codegen + lazy per-CGU decls **`IMPLEMENTED`** (`b2_10k` `o3`: `6,008 ms → 1,043 ms`; `b2_50k` `o3`: `4,954 ms` = `2.22×` Track B / `3.33×` Track A, RSS `292 MiB`; 31/31 tests). File/fn-parallel frontend still `PROPOSED`.
4. Memory hygiene (`dhat`/`heaptrack` RSS cuts; drop AST/HIR immediately).
5. Module interface-hash cache + per-CGU `.o` cache (incremental Track A/B runs).
6. Complete remaining benchmark workloads: user-defined interfaces for B3 (`generic_heavy`), `std.thread`/`core.atomic`/`Send`/`Sync` for B4 (`mt_workqueue`), `Arena` for B5 (`mem_churn`), `simd[T; N]` for B7 (`simd_dot`), `std.fs` for B8 (`file_scan`).

**Risk:** LLVM `-O3` itself may exceed 25% of `rustc` clean release time. Document exact share honestly; pivot via new ADR only with measured proof.

---

## Milestone 4: Jan 13–20, 2027 — Performance Validation & Stabilization

- Full B1–B9 report across **both** Track A & Track B, all 4 build modes, raw data, CIs, RSS, binary sizes, honest gap analysis (noting LLVM 23.1.5 vs 22.1.8).
- Seeded fuzzing (1M+ inputs), stress tests, SysV ABI suite under ASan/UBSan, full doc status sync audit.
- Tag `v0.2-eval` + go/no-go review covering: whether to un-defer Cranelift dev backend, layout-level sharing / erased generics, optional hosted unwinding, or custom backend R&D.

---

## Milestone 5: Post-January 20, 2027 — Ecosystem, Platforms & Self-Hosting (`DEFERRED`)

1. Un-defer as warranted by data: Cranelift dev backend (`artha-cg-clif`), layout-level sharing / erased generics (`ADR-012`), optional hosted unwinding (`UnwindMode::Unwind`, `ADR-014`).
2. Full DWARF v5 debug info (`DIBuilder`), LSP, formatter, package/build manager.
3. Freestanding OS kernel demo (`x86_64-unknown-none`), `aarch64`/`riscv64`/Windows x64, `cdylib`/`staticlib`, C `.h` emitter.
4. `comptime` interpreter over `AIR`, PGO/ThinLTO.
5. Multi-stage self-hosting bootstrap (Stage 0 → 1 → 2 → 3 byte-identical reproducibility check).

---

## Cross-Platform Foundation Roadmap (`ADR-019`)

- **Step 1 — Host and Target Abstraction (`IMPLEMENTED`, 2026-12-31):** `HostSpec` / `TargetSpec` separation, typed capabilities & artifact conventions, `LayoutCache::with_pointer_width`, target-isolated LLVM init & `LLVMGetVersion`, `abi.rs` strict calling-convention boundary, `platform.rs` linker/shim boundary, target-aware cache identity (`artha-cgu-v2` / `artha-native-v2`) & object header validation, `.github/workflows/ci.yml`, `docs/PORTABILITY.md`, 114/114 tests green.
- **Step 2 — Native Windows x86-64 Minimal Compiler (`IMPLEMENTED & VERIFIED on windows-latest CI`, run `52932217911`, branch `portability/win64-step2`, pending merge review):** Pinned official LLVM `23.1.5` dev archive (`LLVM-C.lib` + `LLVM-C.dll`, SHA-256 verified), `win64.rs` minimal scalar C ABI + internal `byval`/`sret` aggregates (explicitly rejecting `extern "C"` aggregates), `clang.exe` + `lld-link`/`link.exe` PE/COFF linking with `-llegacy_stdio_definitions`, Windows `read_rusage` (`GetProcessTimes` + `K32GetProcessMemoryInfo`), arch-aware cache validation & rename retry, `tests/windows/` acceptance suite (`dev`/`o3` parity with C + exit codes `0`/`42`), `windows-x86_64` CI job green. See [PORTABILITY.md](PORTABILITY.md) §6–§7.
- **Step 3 — Comprehensive Microsoft x64 C ABI Interoperability (`IMPLEMENTED & VERIFIED on windows-latest CI`, run `52933560536`, branch `portability/win64-step3`, pending merge review):** Full Win64 aggregate classification (`{1, 2, 4, 8}` B GPR integer vs `PassAbi::IndirectPtr` caller-owned copy / `PassAbi::IndirectSret`), recursive `extern "C"` validation (rejects non-`#[repr(C)]`, ZST, payload enums, `Slice`, `GrowArray`), bidirectional `clang-cl` (`dev`/`o3`) and MSVC `cl.exe` (`o3`) ABI suite (`tests/abi/win64_abi_{artha.artha,c.c}`), `supports_c_aggregate_abi = true`. Variadic user FFI and Windows sanitizers remain unsupported/deferred.
- **Step 4A — Windows Native Resources, Filesystem, Path & Buffered I/O (`IMPLEMENTED & VERIFIED on windows-latest CI`, run `52937336480`, branch `portability/win64-step4a`, pending merge review):** Portable 16-byte tagged `ArthaResource` handles (zero 64-bit `HANDLE` truncation, borrowed std streams, reset-on-close), native shim split (`artha_fs_{linux,windows}.c` without `pthread`), Win32 `*W` Unicode filesystem backend (`artha_fs_windows.c`), Windows drive/UNC/ADS/reserved-name `path.artha`, buffered `io.artha`, `win_fs_io_acceptance.artha` (`symlink_tests=passed` in `dev` & `o3`) and `file_tool_win.artha`. Networking, process management, threading, OS time shims, and Windows `--sanitize` remain explicitly rejected/deferred.
- **Step 4B / 4B.1 — Windows Time, Environment & Hardened Process Management (`IMPLEMENTED & VERIFIED on windows-latest CI`, run `52946223990`, branch `portability/win64-step4b1`, pending merge review):** Split `artha.sys.proc` (`artha_proc_{linux,windows}.c`, no `pthread`), Win32 Job Objects (`CREATE_SUSPENDED` + `KILL_ON_JOB_CLOSE` + `TerminateJobObject`), `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, sorted Unicode env blocks, deadlock-free `Child.read_output()` (`poll`/`PeekNamedPipe`), Linux `/proc` descendant tree kill, `artha_proc_close_res` isolation, 3-level tree kill + 192 KiB dual-pipe + 40-child concurrency verified. Networking and threading remain explicitly rejected.
- **Step 4C — Native Windows Networking (Winsock2) (`IMPLEMENTED & VERIFIED on windows-latest CI`, run `52959391633`, branch `portability/win64-step4c`, pending merge review):** Split `artha.sys.net` (`artha_net_{linux,windows}.c`, `-lws2_32` only when imported, zero `pthread`), `ArthaResource(ARTHA_RES_SOCKET)` preserving 64-bit Win32 `SOCKET` (`fd = -1` on Windows), `SRWLOCK`-refcounted `WSAStartup`/`WSACleanup`, `WSA_FLAG_NO_HANDLE_INHERIT`, `SO_EXCLUSIVEADDRUSE`, IPv4/IPv6 TCP/UDP + `MSG_TRUNC`/`WSAEMSGSIZE` truncation errors, `parse_ip`, bounded `getaddrinfo`, `WSAPoll(POLLOUT)` + `SO_ERROR` non-blocking connect, `artha_res_close` kind-check fix for borrowed sockets, `win_net_acceptance.artha` (`dev`/`o3`/ASan+UBSan), and `net_concurrent_test.c` (80 concurrent echo connections, TSan + ASan+UBSan). TLS and threading remain explicitly rejected.
- **Step 4D — Native Windows Threading, Sync, Atomics & Math (`IMPLEMENTED & VERIFIED on windows-latest CI`, run `52966932097` / `52969558023`):** `stdlib/native/artha_sys_windows.c` (Win32 `CreateThread` trampoline, `SRWLOCK` mutex/rwlock, `CONDITION_VARIABLE`, `TlsAlloc`, `__atomic_*`/MSVC `Interlocked*`), `examples/tcp_echo_server.artha` migrated to `artha_net_res_*`, `examples/config_proc.artha`, `win_thread_acceptance.artha`, `thread_concurrent_test.c` (16,000 ops).
- **Step 4E — Native Windows Compress, Crypto & TLS (`IMPLEMENTED & VERIFIED on windows-latest CI`, run `52968286205` / `52969558023`):** Portable `artha_compress.c` (zlib 1.4 via `vcpkg` / `ARTHA_ZLIB_PREFIX`), `artha_crypto.c` (OpenSSL 3.6.5 incl. Ed25519 via `ARTHA_OPENSSL_PREFIX`), `artha_tls.c` (custom 64-bit `SOCKET`-safe OpenSSL BIO + Windows `ROOT` store via CryptoAPI + `connect_with_ca`), `examples/zip_util.artha` & `examples/diag_reporter.artha` using portable `temp_dir()`, `win_compress_crypto_acceptance.artha`, and `tls_loopback_test.c`.
- **Step 4F — Windows AddressSanitizer (`--sanitize=address`) (`IMPLEMENTED & VERIFIED on windows-latest CI`, run `52969558023`):** `ensure_sanitize_flags_supported` enables `--sanitize=address` on Windows while keeping `--sanitize=undefined`/`--sanitize=thread` explicitly rejected; `find_win_asan_dll` queries `clang --print-resource-dir` to colocate the ABI-matching `clang_rt.asan_dynamic-x86_64.dll` (avoiding stale runner-image DLL mismatch). Clean `win_core_acceptance.artha` passes and `win_asan_oob.artha` exits `1` with `heap-buffer-overflow`.
- **Step 5 — Native macOS x86-64 & ARM64 Support (`DEFERRED`):** Homebrew LLVM discovery, AArch64 LLVM init, Darwin x86-64 / AAPCS64 ABIs, Mach-O `ld64` linking, `artha_sys_macos.c`, `macos-15-intel` / `macos-15` CI jobs.
