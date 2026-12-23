# Application Binary Interface (`ABI.md`)

> **Status:** `ACCEPTED` priority target (`x86_64-unknown-linux-gnu`, System V AMD64 ABI, `ADR-008`), MVS param lowering (`ADR-006`), `panic=abort` (`ADR-014`). **SysV AMD64 struct layout (`#[repr(C)]`/`#[repr(artha)]`), aggregate classification (`INTEGER`/`SSE`/`MEMORY`/`sret`/`byval`), register-spill tracking, and bidirectional `clang` C interop are `IMPLEMENTED`** (`tests/abi/`, `crates/artha-cg-llvm/src/sysv.rs`). Internal Artha calling convention and mangling remain `PROPOSED` (**unstable** until v1.0).
> Cross-references: [TYPE_SYSTEM.md](TYPE_SYSTEM.md), [MEMORY_MODEL.md](MEMORY_MODEL.md), [CODEGEN.md](CODEGEN.md), [STDLIB.md](STDLIB.md).

---

## 1. Platform Priority & Extensibility

- **Initial target (`ACCEPTED`):** `x86_64-unknown-linux-gnu` (ELF64, little-endian, 64-bit pointers).
- **Extensible `TargetSpec`:** Captures pointer width/align, endianness, stack alignment, C primitive sizes, red-zone policy, SIMD features, executable format, and **`UnwindMode`** (`Abort` default; `Unwind` reserved for optional hosted unwinding later per `ADR-014`).

---

## 2. Primitive & View Type Layout (`x86_64-unknown-linux-gnu`)

| Artha Type | Size (bytes) | Align (bytes) | C Equivalent |
|---|---|---|---|
| `()` / empty ZST | 0 | 1 | `void` return (omitted as arg) |
| `bool` | 1 | 1 | `_Bool` (`0` = false, `1` = true) |
| `i8` / `u8` | 1 | 1 | `int8_t` / `uint8_t` |
| `i16` / `u16` | 2 | 2 | `int16_t` / `uint16_t` |
| `i32` / `u32` | 4 | 4 | `int32_t` / `uint32_t` |
| `i64` / `u64` | 8 | 8 | `int64_t` / `uint64_t` |
| `isize` / `usize` | 8 | 8 | `ptrdiff_t` / `size_t` |
| `f32` / `f64` | 4 / 8 | 4 / 8 | `float` / `double` |
| `char` | 4 | 4 | `uint32_t` (valid Unicode scalar) |
| `*const T`, `*mut T`, `fn(...)`, `Box[T]`, `NonNull[T]` | 8 | 8 | `T*` / fn ptr |
| `str` (`IMPLEMENTED`, ADR-018) | 24 | 8 | Private immutable bytes pointer, byte length and nullable owner pointer |
| `int[]` (`IMPLEMENTED`, ADR-018) | 24 | 8 | Private data pointer, element count and capacity |
| `Str`, `Slice[T]`, `MutSlice[T]` (non-escaping views!) | 16 | 8 | `{ T* ptr; size_t len; }` (pass as 2 regs internally; wrap in `#[repr(C)]` struct for C!) |

*(No safe stored `&T`/`&mut T` reference types exist under `ADR-006` Option B.)*

---

## 3. Struct & Enum Representation (`PROPOSED`)

- **`#[repr(artha)]` (default, unstable):** Compiler may reorder fields by descending alignment (tie-break: declaration order) to minimize padding. Alignment = `max(align_i)`; size rounded up to multiple of alignment.
- **`#[repr(C)]` (stable):** Declaration order, standard SysV AMD64 padding; required for direct `extern "C"` structs.
- **`#[repr(packed(N))]` / `#[repr(align(N))]`:** `DEFERRED` post-prototype.
- **`enum`:** Unit-only = smallest unsigned int fitting variants (or explicit `#[repr(u8|u16|u32|i32|C)]`). Tagged union = `{ tag, pad, payload }` under `repr(artha)`.
- **Niche optimization (`PROPOSED`, post-prototype):** `Option[Box[T]]` / `Option[NonNull[T]]` = 8 bytes (null = `None`).

---

## 4. Calling Conventions, MVS Lowering & Stack Alignment

### `extern "artha"` Parameter Lowering (`ADR-006`, unstable internal ABI)
- **`let T` (shared projection):**
  - Trivial small values (`size ≤ 16`, no `UnsafeCell`) passed **by value** in registers (saves indirection!).
  - Large structs (`size > 16`) passed via `readonly nonnull ptr` (NO `noalias` — `f(a, a)` is legal!).
- **`inout T` (exclusive mutable projection):**
  - Passed as `T*` pointer (`noalias` emitted only when exclusivity is proven!) — mutated directly in place (zero copy-in/copy-out!).
- **`sink T` (consuming ownership):**
  - Small values passed by value; large structs via `noalias` hidden pointer (callee owns and drops/moves).
- **`Slice[T]` / `MutSlice[T]` / `Str`:** Scalarized into 2 register args `(ptr, len)` (`readonly` on `Slice`/`Str`, `noalias` on `MutSlice`).

### `extern "C"` (Mandatory Exact System V AMD64 ABI)
- Int/ptr args: `rdi`, `rsi`, `rdx`, `rcx`, `r8`, `r9`; overflow left-to-right on stack.
- FP/SSE args: `xmm0`–`xmm7`.
- Exact SysV `INTEGER`/`SSE`/`MEMORY` eightbyte classification; structs > 16 bytes returned via hidden `sret` in `rdi`.
- Returns: `rax` (+ `rdx`), `xmm0` (+ `xmm1`).
- Callee-saved: `rbx`, `rbp`, `r12`–`r15`.
- **Stack alignment:** `rsp % 16 == 0` before `call` (`rsp % 16 == 8` on callee entry).
- **Red zone:** 128 bytes on hosted Linux; disabled on freestanding (`-mno-red-zone`).
- **Unwinding (`ADR-014`):** `UnwindMode::Abort` emits `nounwind` and omits language unwind landing-pad tables in prototype; note ELF64 `.eh_frame` CFI sections may still be emitted by LLVM/toolchain for debuggers and SysV ABI compliance. `UnwindMode::Unwind` is reserved for later hosted releases.

---

## 5. Symbol Naming & Mangling (`PROPOSED`)

- **Unmangled:** `extern "C"` declarations and `#[no_mangle] pub extern "C" fn ...`.
- **Internal (`_A...`):** `_A<len-prefixed module/item>[_G<canonical_type_args>]_H<8-hex-hash>` (ASCII linker-safe, reversible for diagnostics, unstable until v1.0).

---

## 6. C Interoperability (`ACCEPTED`, replaces v0.1 JSON FFI)

Replaces `legacy-v0.1`'s `libloading` + JSON + leaking `*mut c_char` shim completely:
```artha
extern "C" {
    pub fn malloc(size: usize) -> *mut u8;
    pub fn free(ptr: *mut u8);
    pub fn write(fd: i32, buf: *const u8, count: usize) -> isize;
}
```
- Zero marshaling overhead (direct `call`); calling requires `unsafe { ... }`.
- Exporting Artha to C: `#[no_mangle] pub extern "C" fn add_i32(a: i32, b: i32) -> i32 { a + b }`.
- Varargs (`...`) and `.h` header generator: `DEFERRED` post-Jan 20.

---

## 7. Object Files, Linking & Freestanding

- ELF64 `.o` emitted directly by `LLVMTargetMachineEmitToFile` (`.text`, `.rodata`, `.data`, `.bss`, optional `.debug_*` post-prototype), PIC-capable.
- Hosted Linux linked via `mold 3.0.0` (fallback `ld.lld`, `ld`); `cdylib`/`staticlib` post-Dec 29.
- Freestanding (`x86_64-unknown-none`): zero `libc`, `-mno-red-zone`, custom `_start` and linker script.

---

## 8. ABI Stability Policy (`ACCEPTED`)

- Pre-v1.0: `extern "C"` + `#[repr(C)]` = **stable**; `extern "artha"` + `#[repr(artha)]` + mangling = **unstable**.
