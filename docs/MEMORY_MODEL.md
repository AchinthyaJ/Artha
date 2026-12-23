# Memory and Ownership Model (`MEMORY_MODEL.md`)

> **Status:** **`ACCEPTED` (ADR-006 — Option B):** Mutable Value Semantics (MVS) with restricted, non-escaping projections, explicit moves for non-copyable values, deterministic destruction, sound Law-of-Exclusivity aliasing, zero implicit deep copies, and explicit `unsafe` raw pointers. See **`ADR-018`** for immutable string handles.
> Cross-references: [SPEC.md](SPEC.md), [TYPE_SYSTEM.md](TYPE_SYSTEM.md), [IR.md](IR.md), [ABI.md](ABI.md), [DECISIONS.md](DECISIONS.md).

---

## 1. Design Evaluation Summary

| Approach | Compile Time | Runtime Perf | Ergonomics | Safety | Verdict |
|---|---|---|---|---|---|
| Full Rust NLL / Polonius borrow checker | Heavy | Optimal (`noalias`) | Steep (lifetimes, HRBTs) | Full | Rejected (ADR-006) |
| Option A: Affine + scoped lexical borrows (`&'a T`) | Fast | Optimal (`noalias`) | Good for views, still needs lifetime syntax | Full | Rejected (ADR-006) |
| **Option B: MVS + restricted non-escaping projections** | **Hypothesized fastest safe model** (no lifetime params or outlives solver; **unmeasured until benchmarked**) | **Strong potential** (proven `inout` = `noalias`, proven `let` = `readonly`, no mandatory RC or GC) | Clean for values/games/engines; explicit `move`/`inout`; handles needed for graphs | **Full safe memory & data-race safety** | **`ACCEPTED` (ADR-006)** |
| ARC + elision | Moderate | Fails ≤1% MT target | High | Safe (cycle leaks) | Opt-in `Rc[T]`/`Arc[T]` only |
| Tracing GC | Fast | Unpredictable pauses; breaks OS/game | High | Safe | **Rejected** (ADR-002) |
| Region / Arena allocation | Minimal | Exceptional for batch/engine allocs | Great for frames/ASTs | Safe when scoped | `PROPOSED` idiom in `alloc` |
| Manual (`malloc`/`free`) | Fast | Optimal if bug-free | Error-prone | Unsound | `unsafe` blocks only |

---

## 2. Core Rules of Artha MVS (`ACCEPTED`, ADR-006)

### 2.1 Value Semantics & No Implicit Deep Copies
- Every value behaves logically as an independent value stored inline by default (stack or inside its owning struct/array — zero hidden boxing).
- **`Copy` types:** Trivial plain-old-data types (`i8..i64`, `u8..u64`, `f32`, `f64`, `bool`, `char`, `()`, raw pointers `*const T`/`*mut T`, and structs/arrays composed exclusively of `Copy` fields that opt into `Copy`) copy bitwise implicitly (`memcpy` / register copy).
- **Non-`Copy` types:** Types owning heap buffers or OS resources (`Box[T]`, `Vec[T]`, `String`, `File`, any struct implementing `Drop` or containing non-`Copy` fields) **MUST NEVER be implicitly deep-copied.** Duplicating a non-`Copy` value requires an explicit `.clone()` call (which allocates explicitly and visibly).

### 2.2 Explicit Moves (`move`)
- Every non-`Copy` value has a **single unique owner** at any program point.
- **Rvalues / fresh temporaries** move directly into their target binding/call/field with no annotation needed (e.g., `let v = Vec::[i32].new();`).
- **Lvalues of non-`Copy` type require explicit `move`** to transfer ownership:
  - `let b = move a;`
  - `consume(move b);` (where `consume` declares `sink x: T`)
  - `let pair = Pair { first: move x, second: move y };`
  - `return move result;`
- Using an lvalue after `move` is a compile error (`E0401: use after move`). Re-assigning a new value to a `mut` moved-from variable re-initializes it cleanly.
- **Why explicit `move`?** Prevents accidental ownership theft, makes heap/resource transfers unmistakable in code review, and guarantees zero ambiguity between `let` projection and `sink` transfer.

### 2.3 Parameter Passing Conventions (`let`, `inout`, `sink`)
Every parameter has one of three passing conventions (no `&T` or `&mut T` types!):

| Convention | Syntax (decl / call) | Semantics | Optimizer Guarantee (Soundness!) |
|---|---|---|---|
| **Shared projection** (default) | `fn f(x: T)` or `fn f(let x: T)` / `f(a)` | Read-only non-escaping access for the duration of the call | **`readonly` only when proven** (NOT `noalias` against other `let` params; `f(a, a)` is legal!) |
| **Exclusive projection** | `fn f(inout x: T):` / `f(a)` *(call-site `inout` removed by `ADR-016`; checked from signature!)* | Mutable non-escaping access; modifies caller's storage in place | **`noalias` only when exclusivity is proven** (never blindly from syntax!) |
| **Consuming (sink)** | `fn f(sink x: T)` / `f(move a)` or `f(make())` | Transfers unique ownership into callee; callee drops or returns it | **`noalias` only when unique ownership is proven** |

> **Critical soundness invariant (LLVM `noalias`):** Marking two `let` parameters `noalias` would cause **silent miscompilation** when called as `f(a, a)` if one is read via an indirect pointer alias or compared by address. **Only `inout` parameters** (and `sink` owning pointers) carry LLVM `noalias`! `let` parameters carry `readonly` (and are only `noalias` against `inout` params — already satisfied by exclusivity!).

**`IMPLEMENTED` string field initialization (ADR-018).** In `Player(name: name)` the field receives its own immutable `str` handle. Heap storage stays live until the last handle drops. Literals require no heap allocation. This exception allows field initialization without transferring the original local or implicitly cloning a buffer. Replacing an initialized owned field drops the old value after evaluating the replacement. Growable integer arrays have a single owner and are borrowed during iteration.

### 2.4 Restricted, Non-Escaping Projections & View Types
- Non-escaping view types (`Slice[T]`, `MutSlice[T]`, `Str`) and local projection bindings (`let v = arr.as_slice();`, `inout elem = arr[i];`) provide zero-copy access into existing storage.
- **Non-escaping rules (enforced statically in Stage 8):**
  1. **Cannot be stored in structs, enums, or heap containers** (`struct Bad { s: Str }` and `Vec::[Slice[i32]]` are compile errors `E0410: non-escaping type cannot be stored in escaping container`).
  2. **Cannot escape past the source owner's scope** (returning a view derived from a local variable is a compile error `E0411: projection escapes owner`).
  3. **No mutation or `move` of the source owner while a projection is active.**
  4. **Returning a view derived from parameter(s):** Allowed **without lifetime syntax** via a **conservative join rule** — a returned view is treated as borrowing from **all** input view/projected parameters of the callee; in the caller, it remains valid until any of those candidate source owners is mutated, moved, or exits scope.
  5. **Consequence / known limitation:** Multi-parameter functions that return a view into only *one* parameter (e.g., `fn pick_key(map: Slice[Entry], probe: Str) -> Str`) conservatively lock both inputs while the returned view is alive. Callers either copy/own the result (`String`), consume it immediately in a narrow scope, or use an index return (`Option[usize]`).

### 2.5 Law of Exclusivity (Sound Aliasing)
At any program point, for any storage place `p`:
- **Multiple simultaneous `let` projections** to `p` are allowed.
- **At most one `inout` projection** to `p` may be active, with **zero** overlapping `let` or `inout` projections.
- **Disjoint struct field projections** (`swap(inout s.a, inout s.b)`) are allowed via compact field-path bitmask checking.
- **Overlapping dynamic indexing** (`swap(inout arr[i], inout arr[j])`) cannot be proven disjoint statically and is rejected (`E0412`); provide a checked `slice.swap(i, j)` stdlib helper that checks indices safely once (using `unsafe` internally if needed, or `i == j` branch)!
- Checking is **strictly intra-procedural** (uses function signatures only — no Polonius solver, no outlives DAG, no `'a` inference!).

### 2.6 Stack vs Heap Allocation & Region/Arena Idiom
- **Default = stack / inline value.** Heap allocation is explicit via `alloc` (`Box[T]`, `Vec[T]`, `String`, `Arena`).
- **`Arena` / `Region` (`PROPOSED` in `alloc`):** Bump allocator freeing all allocations in O(1) on exit. Under Option B, arena-allocated objects are accessed safely via **typed index/generation handles** (`ArenaId[T]`) or non-escaping `let`/`inout` callback/subscript projections — zero lifetime parameters needed!

### 2.7 Deterministic Destruction (`Drop`)
- Non-`Copy` types implementing `Drop` (`fn drop(inout self)`) execute deterministically in **reverse declaration order** at scope exit, `return`, `break`, or `continue`.
- **Conditional moves:** A single stack `bool` drop flag tracks ownership only across CFG branches where a value is moved on one path and not another (`AIR` optimization removes redundant flags!).
- **No `Drop` on `Copy` types** (compile error).
- **No unwind drop tables in prototype** (`panic=abort`, ADR-014); drop runs on normal control-flow exits only.

### 2.8 Opt-in Smart Pointers (`alloc`)
- `Box[T]`: unique heap owner (single pointer, zero overhead).
- `Rc[T]` / `Arc[T]`: opt-in shared refcounting (`DEFERRED` post-Jan 20).
- `Cell[T]` / `RefCell[T]`: interior mutability (`RefCell` checks exclusivity dynamically, traps on violation — `DEFERRED` post-prototype).
- `UnsafeCell[T]`: sole sound escape hatch for interior mutation inside `unsafe` (disables `readonly` assumption when nested inside a `let` struct).

---

## 3. Concurrency & Data-Race Prevention (`PROPOSED`, post-Dec 29)

Under MVS, concurrency rules become **extraordinarily clean**:
- `Send`: safe to `move` across threads (`i32`, `Box[T]`/`Vec[T]` when `T: Send`; **not** `Rc[T]` or raw pointers).
- `Sync`: safe to share concurrently via `let` projections across threads (immutable values, `AtomicU64`, `Mutex[T]` when `T: Send`; **not** `Cell[T]`/`RefCell[T]`/`UnsafeCell[T]`).
- Thread spawning requires `sink` / `Send` captures — **zero** shared mutable state without explicit synchronization.
- Atomics use explicit memory orderings (`Relaxed`, `Acquire`, `Release`, `AcqRel`, `SeqCst`) lowered directly to LLVM 23 atomic instructions.

---

## 4. Unsafe Operations & Foreign Memory Interoperability (`ACCEPTED`)

- Raw pointers (`*const T`, `*mut T`) are `Copy` values for low-level systems, OS kernels, allocators, intrusive data structures, and C FFI.
- Constructing a raw pointer from a place (`core.ptr.addr_of(x)` / `addr_of_mut(inout x)` or integer cast) may exist safely or inside `unsafe`; **dereferencing, pointer arithmetic, re-interpreting bytes, calling `extern "C"` functions, and reading/writing mutable globals ALWAYS require `unsafe { ... }`.**
- Foreign memory (`malloc` / OS `mmap`) must never be freed by an incompatible allocator; wrap C handles in a non-`Copy` owning struct implementing `Drop`.

---

## 5. Safety Guarantee Contract (`ACCEPTED`)

| Guarantee | Safe Artha (Compile-time / Trap) | Inside `unsafe` / FFI (Programmer Responsibility) |
|---|---|---|
| No use-after-move / double-free | Compiler enforced (`E0401`, unique owner) | Programmer guarantees unique drop |
| No dangling projections / stored views | Non-escaping check (`E0410`, `E0411`) | Raw pointer liveness |
| No null dereference | Safe values/views non-null | Raw pointer null check |
| No out-of-bounds access | Runtime trap (elided if proven redundant) | Raw pointer offset unchecked |
| No uninitialized reads | Definite-assignment check | `MaybeUninit[T]` reads |
| No aliasing violations with `inout` | Law of Exclusivity (`E0412`) | Programmer honors `noalias` / `UnsafeCell` |
| No implicit deep copies | Explicit `.clone()` only | — |
| No data races | `Send`/`Sync` markers (post-prototype) | Raw pointers / `extern` / static mut |
| No integer div-by-zero / UB overflow | Trap / wrapping (never UB) | Same unless calling unchecked intrinsics |
| No invalid `bool`/`char`/`enum` bits | Constructors enforce validity | Transmute / FFI marshaling |

**Dec 29 prototype scope:** Must enforce definite-initialization, explicit `move` + use-after-move (`E0401`), basic Law of Exclusivity (`let`/`inout` overlap), non-escaping `Slice`/`MutSlice`/`Str` checks (`E0410`/`E0411`), and `unsafe` gating. `Send`/`Sync`, `RefCell`, and `Arena` ship post-prototype ([ROADMAP.md](ROADMAP.md)).

---

## 6. Key Implementation Risks (`ADR-006`)

1. **Conservative view-return aliasing:** May frustrate multi-arg helpers returning a `Str`/`Slice`; mitigate with clear diagnostics recommending index returns or owned values, and re-evaluate if self-hosting hits friction.
2. **Disjoint container indexing:** `swap(inout v[i], inout v[j])` cannot pass static checking; stdlib must supply safe helpers (`slice.swap`, `split_at_mut`-style scoped callback).
3. **Hidden `UnsafeCell` vs `readonly`:** Adding `UnsafeCell` later requires propagating a `contains_unsafe_cell` flag on `TypeInterner` so LLVM does **not** emit `readonly` on `let` params containing `UnsafeCell`! (Track this flag early in `LayoutCache` / type flags even before `Cell`/`Mutex` land.)
