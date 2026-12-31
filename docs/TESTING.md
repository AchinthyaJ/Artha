# Testing & Validation Strategy (`TESTING.md`)

> **Status:** `ACCEPTED` quality policy; test suites are **not yet `IMPLEMENTED`** on `main` (`legacy-v0.1` had only 3 tests in `artha-core/src/lib.rs`).
> **Rule:** Compiler correctness strictly outranks benchmark scores. Never weaken safety or delete a failing test to turn CI green.
> Cross-references: [SPEC.md](SPEC.md), [TYPE_SYSTEM.md](TYPE_SYSTEM.md), [MEMORY_MODEL.md](MEMORY_MODEL.md), [IR.md](IR.md), [CODEGEN.md](CODEGEN.md), [BENCHMARKS.md](BENCHMARKS.md).

---

## 1. Test Pyramid & Categories

| Category | Scope & Method | Must Pass When |
|---|---|---|
| **1. Lexer tests** | Golden tokens: `::`, keywords (`fn`, `return`, `inout`, `sink`, `move`), no lifetime ticks (`'` always `char_lit`), numeric bases/suffixes, escapes, nested comments, invalid UTF-8, overflow literals, zero-panic check | Every lexer PR |
| **2. Parser tests** | AST snapshots: `[T]` decls, `::[T]` expr args vs `arr[i]` indexing, optional cond parens (`if cond { }` and `if (cond) { }`), mandatory braces rejection (`if cond return 1;`), precedence, error recovery | Every parser PR |
| **3. Name resolution tests** | Shadowing, forward refs, circular imports, private visibility, duplicate def, ambiguous import | Every sema PR |
| **4. Positive & negative type tests** | `// @pass` and `// @fail EXXXX @line:col`: `i32` default literal, no implicit widening, `::[T]` instantiation, demand-driven mono, escaping bound rejection (`Vec::[Slice[i32]]` → `E0410`), recursive unsized types, exhaustiveness, depth guards | Every type-system PR |
| **5. MVS memory safety tests (`ADR-006`)** | Definite-init, missing `move` on non-`Copy` lvalue, use-after-move (`E0401`), conditional move drop/no-double-free, `inout` exclusivity (`f(inout x, x)` & `f(inout x, inout x)` rejected `E0412`; disjoint `f(inout s.a, inout s.b)` & `f(x, x)` pass!), non-escaping view stored in struct/enum/Vec rejected (`E0410`), returning local view rejected (`E0411`), conservative multi-param view return enforced, no implicit deep copy, `unsafe` gate, `Send`/`Sync` (post-prototype) | Every Stage 8 PR |
| **6. IR & LLVM verification** | `verify_function` (`AIR`) **and** `LLVMVerifyModule` (`libLLVM-23.so`) **always on** in debug/test/fuzz/CI + negative verifier tests | Every IR / codegen PR |
| **7. Optimization & alias soundness tests** | Compare `--llvm-passes=o0` vs `lean`/`o2`/`o3` stdout/exit code; specifically test `f(a, a)` with two `let` params to verify `let` does **NOT** receive unsound `noalias`, while `inout` does; verify `nounwind` (`ADR-014`) & wrap-vs-trap overflow | Every opt / LLVM PR |
| **8. Codegen & ABI tests** | Exhaustive SysV AMD64 suite (paired `clang` + Artha `.o`): aggregate classification (`INTEGER`, `SSE`, `MEMORY`), mixed int/float struct fields, padding/alignment, register + stack-spill argument passing, scalar/2-reg/`xmm0`+`xmm1`/`sret` return values, `let`/`inout`/`sink` lowering, callbacks, `rsp % 16 == 0`, and **bidirectional C interop (`Artha -> C` and `C -> Artha`)** | Every codegen / ABI PR |
| **9. Differential testing** | Identical algorithms compiled with Artha (LLVM 23.1.5) and `rustc 1.98.1` (LLVM 22.1.8); assert byte-identical stdout and exit code (including panic-abort traps via subprocess) | Every language / opt PR |
| **10. Fuzz testing** | Seeded deterministic mutator (offline-safe) + `cargo-fuzz` when available, targeting lexer, parser, sema, `AIR` verifier, `LLVMVerifyModule` — zero panics/OOM/stack overflow | Continuous / nightly |
| **11. Property-based testing** | PRNG-generated ASTs for precedence, wrapping/trapping identities, struct layout alignment (`offset % align == 0`, non-overlapping fields) | Weekly / layout PRs |
| **12. Crash prevention** | Adversarial fixtures (10,000 nested parens/blocks, deep `A[B[C[...]]]` mono exceeding `MAX_MONO_DEPTH = 128`, error cap) | Before Dec 29 & Jan 20 |
| **13. Integration tests** | End-to-end compile → `mold` link → execute: multi-module, freestanding `-nostdlib`, CLI flags, cache invalidation | Every driver / CLI PR |
| **14. Regression tests** | Permanent reproducer `tests/regressions/issue_<id>.artha` for every fixed bug | Every bugfix PR |
| **15. Benchmark automation** | `benchmarks/run.py` Track A (Cargo release) + Track B (controlled `rustc`): checksums first, then regression gates ([BENCHMARKS.md](BENCHMARKS.md)) | Post-Jan 5 |

---

## 2. Test Directory Layout (`PROPOSED`)

```text
tests/
  ui/            # lex/ parse/ resolve/ types/ mvs/ unsafe/
  ir/            # Golden --emit-air snapshots + LLVM IR attribute checks
  abi/           # Paired .c + .artha SysV AMD64 FFI tests (clang + artha)
  run/           # End-to-end native executables + expected stdout
  differential/  # Paired .artha + .rs parity checks
  stress/        # Deep nesting, MAX_MONO_DEPTH, adversarial inputs
  regressions/   # Permanent bug reproducers
```

---

## 3. UI Test Annotation Format (`PROPOSED`)

Zero external crates (~200-LOC Rust harness parsing header comments):
```artha
// @mode: fail
// @stage: typecheck
// @error: E0308
// @span: 6:19

fn main() -> i32 {
    let x: i32 = "not an int";
    return x;
}
```
Note: `panic=abort` tests assert nonzero abort exit code via subprocess (`@mode: trap`), since in-process unwind catching is deferred (`ADR-014`).

---

## 4. Sanitizers & Minimum Dec 29 Validation Gate

- **Direct Artha codegen sanitizers (`IMPLEMENTED` on `foundation/v0.3`):**
  - `--sanitize=address`: attaches `sanitize_address`, runs LLVM 23 `asan` pass **before** optimizations, links with `clang -fsanitize=address` (includes LSan).
  - `--sanitize=undefined`: forces `OverflowMode::Trap` across all opt levels and links with `clang -fsanitize=undefined`.
  - `--sanitize=thread`: attaches `sanitize_thread`, runs LLVM 23 `tsan-module` pass **before** optimizations, links with `clang -fsanitize=thread`.
  - **Compatible combination:** `--sanitize=address,undefined`.
  - **Unsupported / rejected:** `--sanitize=address,thread` (incompatible shadow memory — rejected loudly); MSan (`opt -passes=msan` aborts with `unsupported operating system` on this LLVM 23 Linux host).
- Host `unsafe` modules (`artha-cg-llvm/src/sys.rs`, arena internals, `mmap`): test under Valgrind/ASan/UBSan or Miri where applicable.
- C-FFI ABI test binaries: compile C side with `clang -fsanitize=address,undefined` to catch stack misalignment or overrun bugs.
- **Dec 29 gate:** Zero lexer/parser panics; UI tests for `ADR-006`/`ADR-007` core rules (explicit `move`, `inout` exclusivity, non-escaping `Slice`/`Str`, `if`/`elif`/`else` chaining, `::[T]`, `i32` default, optional cond parens, mandatory braces); `clang` ABI scalar + >16B struct test; 10+ differential tests vs `rustc`; 100% `verify_function` + `LLVMVerifyModule` pass rate.
- **Cross-platform Windows Step 2 acceptance (`tests/windows/` + `crates/artha-driver/tests/windows_acceptance.rs`):** Hello World, integer/float arithmetic, Fibonacci recursion, nested loops, conditionals, 9-param mixed-type spill function, `isize`/`usize`, fixed-size arrays, exit codes `0` and `42`, paths with spaces, and C reference parity (`win_core_ref.c`), plus rejection fixture `reject_sys.artha`. **Verified on both Linux and `windows-latest` CI** ([run 52932217911](https://github.com/AchinthyaJ/Artha/actions/runs/52932217911), commit `d0e46ad`).
- **Microsoft x64 bidirectional C ABI suite (Step 3 — `tests/abi/win64_abi_{artha.artha,c.c}`):** verifies `Artha -> C` and `C -> Artha` across `S1`, `S2`, `S3`, `F4`, `S5`, `F8`, `Vec2f`, `Mixed8`, `Padded8`, `SseInt16`, `IntSse16`, `SseSse16`, `Padded16`, `Big24`, `OuterNested`, `PtrPair` (LLP64), mutation isolation (`S3`, `S5`, `Big24`, `OuterNested`), register exhaustion with `sret`, 10-`f64` stack spill, and callbacks via `fn_addr` (`artha_cb_scale_vec2f`, `artha_cb_big24`). Compiled and verified on `windows-latest` CI ([run 52933560536](https://github.com/AchinthyaJ/Artha/actions/runs/52933560536), [run 52934541605](https://github.com/AchinthyaJ/Artha/actions/runs/52934541605)) against both `clang-cl` (`dev` & `o3`) and native MSVC `cl.exe`/`link.exe` (`o3`).
- **Windows Step 4A Resources, Filesystem, Path & Buffered I/O (`tests/windows/win_fs_io_acceptance.artha`, `tests/windows/file_tool_win.artha`):** verified in `dev` and `o3` on both Linux (including `--sanitize=address,undefined`) and `windows-latest` CI ([run 52937336480](https://github.com/AchinthyaJ/Artha/actions/runs/52937336480)). Covers portable `Resource` invalid state, borrowed `stdout`, `into_raw_handle`/`from_handle` transfer, double-close/use-after-close, CRT-fd rejection on Windows, empty and 200 KiB files, Unicode & spaced paths, append/seek/flush/truncate, atomic replacement, 64 open/close cycles, temp cleanup, `DirIter`, error paths, Windows drive/UNC/ADS/reserved-name guards, CRLF buffered line I/O, `copy_stream`, and NTFS symlink confinement & safe `remove_dir_all` (`symlink_tests=passed`).
- **Windows Step 4B / 4B.1 Time, Environment & Hardened Process (`tests/windows/win_time_proc_acceptance.artha`, `tests/windows/proc_concurrent_test.c`, unmodified `examples/file_tool.artha`):** verified in `dev` and `o3` on both Linux (including `--sanitize=address,undefined` and `proc_concurrent_test` under TSan + ASan+UBSan) and `windows-latest` CI ([run 52946223990](https://github.com/AchinthyaJ/Artha/actions/runs/52946223990)). Self-spawns to test monotonic `Instant`/`Stopwatch`/`Deadline`, `sleep_ms`, `SystemTime`, exact Gregorian UTC leap-day round trip + ISO8601, `args_count`/`arg_at`, Unicode `set_env`/`get_env`/`unset_env`, `current_pid`, verbatim argv quoting, `capture_stdout`/`capture_stderr`, custom `cwd`/`env` (including unsorted custom env block), nonzero exit code `7`, `wait_timeout` + `kill`, double-`wait` rejection, `NotFound`, quoted executable path rejection, invalid `cwd` cleanup, **192 KiB simultaneous stdout+stderr** via `Child.read_output()`, **3-level nested process-tree `kill_group`**, `artha_res_close` rejecting `ARTHA_RES_PROCESS`, and **40 concurrent subprocesses (8 threads × 5 children)** in `proc_concurrent_test.c`, plus unmodified `examples/file_tool.artha` self-demo and `stat`.
- **Windows Step 4C Native Winsock2 Networking (`tests/windows/win_net_acceptance.artha`, `tests/windows/net_concurrent_test.c`):** verified in `dev` and `o3` on both Linux (including `--sanitize=address,undefined` and `net_concurrent_test` under TSan + ASan+UBSan) and `windows-latest` CI ([run 52959391633](https://github.com/AchinthyaJ/Artha/actions/runs/52959391633)).
- **Windows Steps 4D / 4E / 4F — Win32 Threads, Compress/Crypto/TLS, & ASan (`win_thread_acceptance.artha`, `thread_concurrent_test.c`, `win_compress_crypto_acceptance.artha`, `tls_loopback_test.c`, `win_asan_oob.artha`):** verified in `dev` and `o3` on both Linux and `windows-latest` CI ([run 52969558023](https://github.com/AchinthyaJ/Artha/actions/runs/52969558023)).
  - Threading/sync/atomics/math: `AtomicU64` (all orderings + CAS), `Mutex`, `RwLock`, `Condvar` timeout, `ThreadLocal`, `ArcStr`, `ChannelI64` send/recv/close, `spawn_raw`/`JoinHandle` + double-join rejection, `is_send::[ChannelI64]() == true` (with `RawChanI64` marked `#[unsafe_send]` while `is_send::[Vec[str]]() == false`), `artha.math` (`sqrt_f64`/`pow_f64`/`hypot_f64`/`sin_f64`/`cos_f64`), `examples/config_proc.artha`, `examples/tcp_echo_server.artha` (`artha_net_res_*`), self-spawning `examples/proc_supervisor.artha` (6/6 examples on both Linux & Windows), and `thread_concurrent_test.c` (8 threads, 16,000 ops, TSan + ASan+UBSan clean on Linux).
  - Compression/crypto/TLS: raw DEFLATE/zlib/gzip + bomb/limit rejection (`OutputLimitExceeded`), safe ZIP + zip-slip block, CSPRNG, `constant_time_eq`, `zeroize`, SHA-256 NIST vector, SHA-512, HMAC-SHA256, AES-256-GCM + tamper rejection, PBKDF2, Ed25519 keygen/sign/verify/tamper, `examples/zip_util.artha`, `examples/diag_reporter.artha` (using portable `temp_dir()`), and `tls_loopback_test.c` (OpenSSL 3.6.5 + Windows `ROOT` trust store rejecting untrusted self-signed cert, hostname mismatch rejection, pinned CA echo over 64-bit `SOCKET`-safe BIO, ASan+UBSan+LSan clean on Linux).
  - Windows ASan (`--sanitize=address`): `win_core_acceptance.artha --opt=o2 --sanitize=address` passes cleanly (`118 9 55 76 298 8 100 408 150`); `win_asan_oob.artha --opt=o2 --sanitize=address` exits `1` detecting `AddressSanitizer` / `heap-buffer-overflow` (automatically colocating `clang.exe`'s matching `clang_rt.asan_dynamic-x86_64.dll` via `--print-resource-dir`). Probed on `windows-latest` (`run 53057859845`): `--sanitize=thread` is unsupported by upstream LLVM 23.1.5 (`unsupported option '-fsanitize=thread' for target 'x86_64-pc-windows-msvc'`); `clang_rt.ubsan_standalone-x86_64.lib` exists but fails to link under default dynamic CRT (`LNK4217` `_errno`, `exit=1`). Both remain explicitly rejected on Windows.
- **Cross-target `--emit-obj` & Windows B1/B6/B9 parity (`main` [run 53057859845](https://github.com/AchinthyaJ/Artha/actions/runs/53057859845)):** Linux→Win64 COFF `0x8664` (`534 B`) and Win64→Linux ELF64 (`1648 B`) object emission verified (cross-linking remains rejected). Windows `o3 --no-cache` benchmark checksums match Linux identically: `b1_nbody_primes` (`159895421590035 12339283`, `152.30 ms` compile / `30.2 MiB` RSS / `36.61 ms` run), `b6_datastructs` (`22399960000 6605546465505545697`, `175.51 ms` compile / `32.7 MiB` RSS / `16.01 ms` run), `b9_voxel_bench` (`32937152`, `136.39 ms` compile / `28.6 MiB` RSS / `13.04 ms` run).
