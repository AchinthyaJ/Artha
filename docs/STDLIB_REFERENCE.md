# Artha Standard Library Reference (`STDLIB_REFERENCE.md`)

> **Status:** `IMPLEMENTED` on Linux `x86_64` (`x86_64-unknown-linux-gnu`) **and** native Windows `x86_64` (`x86_64-pc-windows-msvc`, CI [run 52969558023](https://github.com/AchinthyaJ/Artha/actions/runs/52969558023)) across all stdlib modules (`artha.core`, `artha.alloc`, `artha.bytes`, `artha.parse`, `artha.math`, `artha.time`, `artha.std.time`, `artha.string`, `artha.path`, `artha.collections`, `artha.io`, `artha.fs`, `artha.sys.{types,fs,proc,net}`, `artha.process`, `artha.net`, `artha.thread`, `artha.json`, `artha.toml`, `artha.regex`, `artha.compress`, `artha.crypto`, `artha.tls`).
> Platform-dependent OS contracts are isolated behind `stdlib/native/artha_sys.h` with split shims: `artha_fs_{linux,windows}.c` (resources/fs/dir/io), `artha_proc_{linux,windows}.c` (time/env/process), `artha_net_{linux,windows}.c` (TCP/UDP/DNS/poll, `-lws2_32` on Windows only when imported), `artha_sys_{linux,windows}.c` (threading/sync/atomics), plus portable `artha_compress.c`, `artha_crypto.c`, and `artha_tls.c` (64-bit `SOCKET`-safe OpenSSL BIO + Windows `ROOT` store).
> **Zero mandatory runtime:** binaries only link native C shims and system libraries (`-lm`, `-lpthread`, `-lws2_32`, `-lshell32`, `-lz`/`zlib`, `-lcrypto`/`libcrypto`, `-lssl`/`libssl`, `-lcrypt32`) when the corresponding module is imported.

## Module Index

| Module | File | Native Dependency | Status |
|---|---|---|---|
| `artha.core.option` | `stdlib/artha/core/option.artha` | None (freestanding) | `IMPLEMENTED` |
| `artha.alloc.box` | `stdlib/artha/alloc/box.artha` | libc `malloc`/`free` | `IMPLEMENTED` |
| `artha.alloc.vec` | `stdlib/artha/alloc/vec.artha` | libc `realloc`/`free` | `IMPLEMENTED` |
| `artha.bytes` | `stdlib/artha/bytes.artha` | None | `IMPLEMENTED` |
| `artha.parse` | `stdlib/artha/parse.artha` | None | `IMPLEMENTED` |
| `artha.math` | `stdlib/artha/math.artha` | `-lm` | `IMPLEMENTED` |
| `artha.time` | `stdlib/artha/time.artha` | `artha_proc` | `IMPLEMENTED` (Linux + Windows) |
| `artha.std.time` | `stdlib/artha/std/time.artha` | `artha_proc` | `IMPLEMENTED` (Linux + Windows) |
| `artha.string` | `stdlib/artha/string.artha` | None | `IMPLEMENTED` |
| `artha.path` | `stdlib/artha/path.artha` | `artha_fs` (for `canonicalize`/`resolve_confined`/OS separator) | `IMPLEMENTED` (Linux + Windows) |
| `artha.collections` | `stdlib/artha/collections.artha` | `artha_proc` (hash seeding) | `IMPLEMENTED` (Linux + Windows) |
| `artha.io` | `stdlib/artha/io.artha` | `artha_fs` | `IMPLEMENTED` (Linux + Windows) |
| `artha.fs` | `stdlib/artha/fs.artha` | `artha_fs` | `IMPLEMENTED` (Linux + Windows) |
| `artha.sys.types` | `stdlib/artha/sys/types.artha` | None (pure types/constants) | `IMPLEMENTED` (Linux + Windows) |
| `artha.sys.fs` | `stdlib/artha/sys/fs.artha` | `artha_fs` (no `pthread`) | `IMPLEMENTED` (Linux + Windows) |
| `artha.sys.proc` | `stdlib/artha/sys/proc.artha` | `artha_proc` (no `pthread`, `-lshell32` on Win) | `IMPLEMENTED` (Linux + Windows) |
| `artha.process` | `stdlib/artha/process.artha` | `artha_proc` + `artha_fs` | `IMPLEMENTED` (Linux + Windows) |
| `artha.sys.net` | `stdlib/artha/sys/net.artha` | `artha_net` (no `pthread`, `-lws2_32` on Win) | `IMPLEMENTED` (Linux + Windows) |
| `artha.net` | `stdlib/artha/net.artha` | `artha_net` + `artha_fs` (no `pthread`) | `IMPLEMENTED` (Linux + Windows) |
| `artha.tls` | `stdlib/artha/tls.artha` | `artha_tls`, OpenSSL `ssl`/`crypto` (+ Win32 `crypt32`) | `IMPLEMENTED` (Linux + Windows) |
| `artha.thread` | `stdlib/artha/thread.artha` | `artha_sys` (`-lpthread` Linux / Win32 `SRWLOCK`) | `IMPLEMENTED` (Linux + Windows) |
| `artha.json` | `stdlib/artha/json.artha` | None | `IMPLEMENTED` |
| `artha.toml` | `stdlib/artha/toml.artha` | None | `IMPLEMENTED` |
| `artha.regex` | `stdlib/artha/regex.artha` | None | `IMPLEMENTED` |
| `artha.compress` | `stdlib/artha/compress.artha` | `artha_compress`, `zlib` | `IMPLEMENTED` (Linux + Windows) |
| `artha.crypto` | `stdlib/artha/crypto.artha` | `artha_crypto`, OpenSSL `crypto` | `IMPLEMENTED` (Linux + Windows) |
| `artha.sys` | `stdlib/artha/sys/mod.artha` | `artha_sys` (`-lpthread` Linux / Win32) | `IMPLEMENTED` (Linux + Windows) |

## Safety & Security Contracts

1. **Ownership & MVS:** Every resource handle (`File`, `DirIter`, `BufReader`, `BufWriter`, `TcpListener`, `TcpStream`, `UdpSocket`, `TlsStream`, `Child`, `JoinHandle`, `Mutex`, `RwLock`, `Condvar`, `ThreadLocal`, `AtomicU64`, `ArcStr`, `ChannelI64`) releases its OS/heap resource deterministically in `drop`. `File`, `DirIter`, `BufReader`, and `BufWriter` wrap a 16-byte tagged `Resource` descriptor (`raw: u64`, `kind: u32`, `flags: u32`) so 64-bit Windows `HANDLE`s are never truncated, invalid state (`UINT64_MAX`) never collides with fd `0`, borrowed standard streams are never closed on drop, and `close` resets the handle to invalid to prevent double-close and use-after-close.
2. **Thread safety (`is_send::[T]()`):** `str` uses single-threaded non-atomic refcounting and is explicitly **not** `Send` (`is_send::[str]() == false`, `is_send::[Vec[str]]() == false`). Cross-thread text uses `ArcStr` (atomic refcount).
3. **Path confinement:** `artha.path.normalize` is strictly lexical and never a security boundary. Use `resolve_confined(base_dir, user_path)` for untrusted paths (performs OS `realpath` / `GetFinalPathNameByHandleW` check against symlinks, Windows junctions/reparse points, traversal, drive prefixes, NTFS alternate data streams, trailing dots/spaces, and reserved DOS names `CON`/`PRN`/`AUX`/`NUL`/`COM1..9`/`LPT1..9`). `remove_dir_all` uses `symlink_metadata` and unlinks directory symlinks/junctions via `RemoveDirectoryW` without touching their target.
4. **No shell injection & managed process trees:** `artha.process.Command` passes explicit `argv`/`envp` directly to `execvp`/`execvpe` (POSIX) or `CreateProcessW` with Microsoft inverse quoting and sorted Unicode env blocks (Windows) — never invokes a shell. Windows spawns children `CREATE_SUSPENDED` into a `KILL_ON_JOB_CLOSE` Job Object and restricts inherited handles via `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`; `kill_group` calls `TerminateJobObject` (never falling back to single-child kill). On Linux, `kill_group` pauses the root with `SIGSTOP`, collects descendants from `/proc`, and signals both process groups and descendants — this is **best-effort**, not guaranteed replay or sandbox isolation. `Child.read_output()` drains stdout and stderr simultaneously via `poll()` / `PeekNamedPipe()` without pipe-buffer deadlock.
5. **Portable socket ownership & strict truncation:** `TcpListener`, `TcpStream`, and `UdpSocket` wrap `ArthaResource(ARTHA_RES_SOCKET)` so 64-bit Win32 `SOCKET` values are never truncated (`pub i32 fd` is strictly `-1` on Windows and retained for Linux compat). `artha_res_close` explicitly rejects `ARTHA_RES_SOCKET` and `ARTHA_RES_PROCESS` (even when borrowed); sockets close strictly via `artha_net_res_close`. Winsock2 uses `SRWLOCK`-refcounted `WSAStartup`/`WSACleanup` per live socket/DNS call, `WSA_FLAG_NO_HANDLE_INHERIT`, `SO_EXCLUSIVEADDRUSE`, and `WSAPoll(POLLOUT)` + `getsockopt(SO_ERROR)` for non-blocking connect. Truncated UDP datagrams fail explicitly with `NetError.Truncated` (`MSG_TRUNC` on Linux, `WSAEMSGSIZE` on Windows).
5. **Bounded parsing & decompression:**
   - `artha.json`: strict RFC 8259, UTF-8 validation, surrogate pairs, duplicate-key rejection, `max_depth = 64`, `max_bytes = 64 MiB`.
   - `artha.toml`: tables, nested/dotted keys, arrays, arrays of tables, multiline strings, date/time values, duplicate-key rejection, line/col errors.
   - `artha.regex`: Thompson NFA guaranteed O(n·m) execution (ReDoS-immune), bounded pattern length (4096) and state count (2048).
   - `artha.compress`: bounded decompression caps + zip-slip path traversal rejection + CRC-32 verification.
6. **Audited cryptography & TLS:** Zero custom crypto. `artha.crypto` wraps OpenSSL `libcrypto` (CSPRNG, SHA-256/512, HMAC-SHA256, AES-256-GCM AEAD, PBKDF2-HMAC-SHA256, Ed25519, `CRYPTO_memcmp`, `OPENSSL_cleanse`). `artha.tls` enforces TLS ≥ 1.2, system CA trust store, SNI, and hostname verification by default.

## Cross-Platform Strategy

- All POSIX structs (`struct stat`, `struct dirent`, `struct addrinfo`, `struct pollfd`, `pthread_*_t`, `errno`, `struct timespec`) are encapsulated inside `stdlib/native/artha_sys.h` + `stdlib/native/artha_sys_linux.c`.
- macOS and Windows support requires implementing `stdlib/native/artha_sys_macos.c` / `stdlib/native/artha_sys_windows.c` against the same header contract. No other platform is claimed as tested until verified on that platform.

## Compiler Enhancements Added for Stdlib Support

- `#[link(name = "...")]` and `#[link(native = "...")]` attributes for on-demand native library/shim linking (zero cost when unused).
- `#[unsafe_send]` attribute and compile-time `is_send::[T]()` intrinsic.
- `slice_from_raw_parts::[T]` / `mut_slice_from_raw_parts::[T]` (`unsafe`-gated).
- `str_from_raw_utf8` (`unsafe`-gated), safe `is_valid_utf8(Slice[u8])`, `str == str`, `str != str`, `str + str`, `s.len()`, and standalone `"{expr}"` string interpolation.
- `fn_addr(name)` (`unsafe`-gated) for C/pthread entry points.
- `inout` method receivers and arguments on struct field projections (`self.buf.push(...)`).
- Sound `Drop` fixes discovered during testing:
  1. Payload-enum `match` disarming scrutinee drop flag on move-out (prevents double-free on `Option[Vec]`/`Result[File, E]`/etc.).
  2. Post-call drop for owning rvalue temporaries passed to `let` parameters (prevents leaks on e.g. `map.insert("key_{i}", v)`).
  3. `extern "C"` deduplication registering local visibility in every declaring module (prevents spurious `E0603`).
  4. Deterministic name mangling for internal functions matching C/libc symbols (prevents `artha.fs.rename` from hijacking `libc::rename` in multi-CGU links).
  5. `ExtractEnumField` skipping `load void` for `Unit`/ZST enum payloads (`Result[(), E]`).
