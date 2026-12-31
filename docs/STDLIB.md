# Standard Library Architecture (`STDLIB.md`)

> **Status:** `ACCEPTED` layered freestanding design (`ADR-009`), aligned with MVS (`ADR-006`), `ADR-017` namespace `artha` (`import artha.core`, `artha.io`, `artha.math`, `artha.fs`, `artha.net`, `artha.thread`, prelude `output()`/`input()`/`int()`/`uint()`/`float()`/`str()`), and `panic=abort` (`ADR-014`).
> **Comprehensive hosted stdlib (`IMPLEMENTED` on Linux x86_64):** see [STDLIB_REFERENCE.md](STDLIB_REFERENCE.md) for the complete API index, safety/security contracts, and platform abstraction layer (`stdlib/native/artha_sys.h`).
> Legacy v0.1 note: `artha-stdlib` on `legacy-v0.1` was a 5-line stub while `sqlite`/`http`/`template`/`json`/`color`/`a.t` were hardcoded in `interpret.rs`. All are **removed from the compiler**.
> Cross-references: [MEMORY_MODEL.md](MEMORY_MODEL.md), [ABI.md](ABI.md), [PORTABILITY.md](PORTABILITY.md), [SPEC.md](SPEC.md), [DECISIONS.md](DECISIONS.md).

### Hosted prelude (`IMPLEMENTED`, ADR-018)

The driver embeds the private Artha sources in `crates/artha-driver/src/prelude/` and selects helpers during compilation. `str` handles use static or reference-counted UTF-8 storage. `input` uses hosted standard input and grows a checked buffer. `int[]` uses checked allocation, indexing and deterministic release. The public subset and limits are in [SPEC.md](SPEC.md). Programs using none of these features receive none of these helpers.

---

## 1. Layering Architecture (Zero Mandatory Runtime)

```mermaid
flowchart TD
    CORE["core (freestanding, zero OS, zero heap)"]
    ALLOC["alloc (Allocator, Box, Vec, String, Arena)"]
    SYS["sys::linux (thin raw syscall / libc wrappers)"]
    STD["std (FS, Net, Thread, Sync, Time, Process, IO)"]
    EXT["External packages (HTTP, JSON, SQLite, Templates, TUI)"]

    CORE --> ALLOC
    CORE --> SYS
    ALLOC --> STD
    SYS --> STD
    STD --> EXT
```

OS kernels/bare-metal binaries import only `core` (and optionally `alloc` with a custom allocator). Unused symbols dead-strip via `-ffunction-sections` + `--gc-sections` in `mold`/`ld.lld`.

---

## 2. Layer Specifications

### Layer 1: `core` — Freestanding (`PROPOSED`)
- `core.marker`: `Copy`, `Clone` (explicit deep copy — **never implicit**, `ADR-006`!), `Drop` (`fn drop(inout self)`), `Send` (safe to `move` across threads), `Sync` (safe for concurrent `let` projections), `Sized`.
- `core.ops`: `Add`, `Sub`, `Mul`, `Div`, `Rem`, `Eq`, `Ord`, `Index`.
- `core.option` & `core.result`: `Option[T]`, `Result[T, E]`.
- `core.mem`: `size_of::[T]()`, `align_of::[T]()`, `swap(inout a: T, inout b: T)`, `replace(inout dst: T, sink val: T) -> T`, `forget(sink val: T)`, `MaybeUninit[T]`.
- `core.ptr`: `NonNull[T]`, `addr_of(x)`, `addr_of_mut(inout x)`, `read`, `write`, `offset`, `copy_nonoverlapping`, `null`.
- `core.slice` & `core.str`: operations on non-escaping `Slice[T]`, `MutSlice[T]`, `Str` — including safe `swap(inout self, i: usize, j: usize)` and scoped `split_at_mut`-style helpers so callers never violate the Law of Exclusivity (`E0412`)!
- `core.math`: `wrapping_*`, `checked_*`, `saturating_*`, `clz`/`ctz`/`popcnt`, IEEE 754 `abs`/`min`/`max`/`sqrt`/`floor`/`ceil`/`fma` (LLVM intrinsics — no mandatory `libm`).
- `core.simd` (`DEFERRED` post-Dec 29): `simd[T; N]` ops/shuffles/reduces.
- `core.atomic` (post-Dec 29): `AtomicU32`, `AtomicU64`, `AtomicBool`, `AtomicPtr`, `Ordering`.
- `core.fmt`: zero-alloc formatter writing into `MutSlice[u8]` / writer sink.
- `core.panic`: `#[panic_handler]` hook; **`panic=abort`** in prototype (`ADR-014`), interface compatible with future optional hosted unwinding.

### Layer 2: `alloc` — Allocation Layer (`PROPOSED`)
- `Allocator` interface: `alloc(size, align) -> *mut u8`, `realloc(...)`, `dealloc(ptr, size, align)`.
- Default hosted `GlobalAlloc`: wraps `libc` `malloc`/`realloc`/`free` (swappable later).
- `Arena` / `Region`: O(1) bump allocator; exposes typed handles (`ArenaId[T]`) or non-escaping callback/subscript projections (no lifetime params under `ADR-006`!).
- Collections (all generic params default to **escaping** types — `Vec::[Slice[i32]]` rejected statically!):
  - `Box[T]`: unique heap owner (niche-eligible with `Option[Box[T]]` post-prototype).
  - `Vec[T]`: `{ ptr, len, cap }`; `push(inout self, sink val: T)` (explicit `move` for non-`Copy` lvalues!).
  - `String`: owned UTF-8 `Vec[u8]`; `.as_str() -> Str` non-escaping view.
  - `HashMap[K, V]`: flat open-addressing map (post-prototype, for `B6`).
  - `Rc[T]` / `Arc[T]`: opt-in refcounting (`DEFERRED` post-Jan 20).

### Layer 3: `sys` — OS Boundary (`PROPOSED`; Linux `IMPLEMENTED`)
- `sys.linux.x86_64`: `stdlib/native/artha_sys.h` + `stdlib/native/artha_sys_linux.c` (all `unsafe` isolated here). See [PORTABILITY.md](PORTABILITY.md) §5 for the full classification of platform-independent, portable C, POSIX-common, OS-specific, and architecture-specific operations, and for the pre-Windows `int32_t fd` handle-table revision prerequisite. `artha.core` remains completely OS-independent.

### Layer 4: `std` — Hosted Standard Library (`PROPOSED`)
- `std.io`: `Read`, `Write`, `BufReader`, `BufWriter`, `stdin`/`stdout`/`stderr`, typed `print`/`println`.
- `std.fs`: `File`, `read_all_bytes`, `read_to_string`, `write_all`, `metadata`.
- `std.time`: `Instant` (`CLOCK_MONOTONIC`), `Duration`, `SystemTime`.
- `std.env` / `std.process`: `args`, `env_var`, `exit(code)`.
- `std.thread` / `std.sync`: OS threads (`sink` / `Send` captures), `Mutex[T]`, `RwLock[T]`, `Condvar`, `Once`, `Barrier` (post-Dec 29).
- `std.net`: TCP/UDP sockets (`DEFERRED` post-Jan 20).
- `std.ffi`: `CStr`, `CString`, C type aliases.

### Layer 5: External / Optional Packages (`DEFERRED`)
HTTP, JSON, SQLite, templates, ANSI color, RNG — strictly outside `core`, `std`, and `arthac`.

---

## 3. Minimal Dec 29 Prototype Subset (`PROPOSED`)

- `core`: primitives, `Option`/`Result`, `core.ptr`/`core.mem` basics, `Slice[T]`/`MutSlice[T]`/`Str` basics.
- `alloc`: minimal `Box[T]` + `Vec[T]` via `extern "C" malloc/realloc/free`.
- `std.io`: `print_i64`, `print_str`, `eprint_str` (minimal `write(1/2, ...)` wrappers).
- `std.time`: `monotonic_ns()` via `clock_gettime`.
