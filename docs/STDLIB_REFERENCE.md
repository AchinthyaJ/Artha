# Artha Standard Library Reference (`STDLIB_REFERENCE.md`)

> **Status:** `IMPLEMENTED` on Linux `x86_64` (`x86_64-unknown-linux-gnu`).
> Platform-dependent OS contracts are isolated behind `stdlib/native/artha_sys.h` (`stdlib/native/artha_sys_linux.c`) so macOS and Windows backends can implement the same ABI without altering public Artha APIs.
> **Zero mandatory runtime:** binaries only link native C shims and system libraries (`-lm`, `-lpthread`, `-lz`, `-lcrypto`, `-lssl`) when the corresponding module is imported.

## Module Index

| Module | File | Native Dependency | Status |
|---|---|---|---|
| `artha.core.option` | `stdlib/artha/core/option.artha` | None (freestanding) | `IMPLEMENTED` |
| `artha.alloc.box` | `stdlib/artha/alloc/box.artha` | libc `malloc`/`free` | `IMPLEMENTED` |
| `artha.alloc.vec` | `stdlib/artha/alloc/vec.artha` | libc `realloc`/`free` | `IMPLEMENTED` |
| `artha.bytes` | `stdlib/artha/bytes.artha` | None | `IMPLEMENTED` |
| `artha.parse` | `stdlib/artha/parse.artha` | None | `IMPLEMENTED` |
| `artha.math` | `stdlib/artha/math.artha` | `-lm` | `IMPLEMENTED` |
| `artha.time` | `stdlib/artha/time.artha` | `artha_sys` | `IMPLEMENTED` |
| `artha.std.time` | `stdlib/artha/std/time.artha` | compat wrapper | `IMPLEMENTED` |
| `artha.string` | `stdlib/artha/string.artha` | None | `IMPLEMENTED` |
| `artha.path` | `stdlib/artha/path.artha` | `artha_sys` (for `canonicalize`/`resolve_confined`) | `IMPLEMENTED` |
| `artha.collections` | `stdlib/artha/collections.artha` | `artha_sys` (hash seeding) | `IMPLEMENTED` |
| `artha.io` | `stdlib/artha/io.artha` | `artha_sys` | `IMPLEMENTED` |
| `artha.fs` | `stdlib/artha/fs.artha` | `artha_sys` | `IMPLEMENTED` |
| `artha.process` | `stdlib/artha/process.artha` | `artha_sys` | `IMPLEMENTED` |
| `artha.net` | `stdlib/artha/net.artha` | `artha_sys` | `IMPLEMENTED` |
| `artha.tls` | `stdlib/artha/tls.artha` | `artha_tls`, `-lssl -lcrypto` | `IMPLEMENTED` |
| `artha.thread` | `stdlib/artha/thread.artha` | `artha_sys`, `-lpthread` | `IMPLEMENTED` |
| `artha.json` | `stdlib/artha/json.artha` | None | `IMPLEMENTED` |
| `artha.toml` | `stdlib/artha/toml.artha` | None | `IMPLEMENTED` |
| `artha.regex` | `stdlib/artha/regex.artha` | None | `IMPLEMENTED` |
| `artha.compress` | `stdlib/artha/compress.artha` | `artha_compress`, `-lz` | `IMPLEMENTED` |
| `artha.crypto` | `stdlib/artha/crypto.artha` | `artha_crypto`, `-lcrypto` | `IMPLEMENTED` |
| `artha.sys` | `stdlib/artha/sys/mod.artha` | `artha_sys`, `-lpthread` | `IMPLEMENTED` |

## Safety & Security Contracts

1. **Ownership & MVS:** Every resource handle (`File`, `DirIter`, `BufReader`, `BufWriter`, `TcpListener`, `TcpStream`, `UdpSocket`, `TlsStream`, `Child`, `JoinHandle`, `Mutex`, `RwLock`, `Condvar`, `ThreadLocal`, `AtomicU64`, `ArcStr`, `ChannelI64`) releases its OS/heap resource deterministically in `drop`.
2. **Thread safety (`is_send::[T]()`):** `str` uses single-threaded non-atomic refcounting and is explicitly **not** `Send` (`is_send::[str]() == false`, `is_send::[Vec[str]]() == false`). Cross-thread text uses `ArcStr` (atomic refcount).
3. **Path confinement:** `artha.path.normalize` is strictly lexical and never a security boundary. Use `resolve_confined(base_dir, user_path)` for untrusted paths (performs OS `realpath` check against symlinks and traversal).
4. **No shell injection:** `artha.process.Command` passes explicit `argv`/`envp` arrays directly to `execvp`/`execvpe` — never invokes `/bin/sh`.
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
