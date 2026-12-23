# Type System Specification (`TYPE_SYSTEM.md`)

> **Status:** `ACCEPTED` core decisions: static unboxed types (`ADR-002`), MVS non-escaping views with no lifetimes (`ADR-006`), `ADR-017` beginner-friendly type aliases (`int`=`i32`, `uint`=`u32`, `float`=`f64`, `str`=owned UTF-8) + family-checked representation overrides (`int x:i8`, `uint id:u16`, `float p:f32`) + local non-recursive return-type inference (superseding `ADR-016`/`ADR-007`), `[T]`/`::[T]` generics, demand-driven canonical-deduplicated monomorphization (`ADR-012`). Inference/interface details are `PROPOSED`.
> Independent of parser syntax; see [SPEC.md](SPEC.md) for surface forms and [ABI.md](ABI.md) for byte layouts.

### Hosted values (`IMPLEMENTED`, ADR-018)

In a `str` context a literal is an immutable UTF-8 handle. C string arguments retain their pointer representation. The compiler resolves `int[]` and `i32[]` to the same owning type. Context-free list literals remain fixed arrays. Both hosted types are opaque and non-Copy. See [MEMORY_MODEL.md](MEMORY_MODEL.md) for field initialization and [SPEC.md](SPEC.md) for supported operations.

---

## 1. Design Goals

1. **Predictable, near-linear compile time:** No exponential unification, no lifetime-outlives solver, no backtracking trait search, no overload resolution.
2. **Zero boxing:** Every concrete type maps directly to a known size, alignment, and register/aggregate representation.
3. **One-pass generic template checking:** Generic bodies verify **once** against declared interface bounds before demand-driven instantiation.
4. **Static escaping separation:** Non-escaping view types (`Slice[T]`, `MutSlice[T]`, `Str`) are tracked directly via a single flag bit (`is_non_escaping`) — zero lifetime parameters!

---

## 2. Canonical Type Representation (`PROPOSED`)

Interned in `TypeInterner` and passed everywhere as `TypeId(u32)` (4 bytes, `Copy`, O(1) equality):

```rust
pub struct TypeId(u32); // Index into arena Vec<TypeKind>

pub enum ParamMode { Let, Inout, Sink } // MVS convention (ADR-006)

pub enum TypeKind {
    // Primitives (reserved fixed TypeIds 0..15 — zero hash lookup!)
    Unit, Never, Bool, Char,
    I8, I16, I32, I64, ISize,
    U8, U16, U32, U64, USize,
    F32, F64,

    // Non-escaping views (ADR-006 Option B — no stored references or lifetimes!)
    Str,                            // { ptr: *const u8, len: usize }, non-escaping
    Slice(TypeId),                  // { ptr: *const T, len: usize }, non-escaping
    MutSlice(TypeId),               // { ptr: *mut T, len: usize }, non-escaping

    // Compounds (structural hash-consing)
    Tuple(TypeListId),
    Array { elem: TypeId, len: u64 },
    RawPtr { mutability: Mut, inner: TypeId },
    FnPtr { params: ParamSigListId, ret: TypeId, abi: AbiKind },

    // Nominals
    Struct(DefId, TypeListId),      // nominal identity + type args
    Enum(DefId, TypeListId),

    // Type-checking / generic-only (never reach backend!)
    Param(u16),                     // de Bruijn-style generic param index
    Infer(InferVarId),              // function-local unification var
    IntVar(InferVarId),             // untyped integer literal (defaults to i32!)
    FloatVar(InferVarId),           // untyped float literal (defaults to f64)
    Error,                          // poison type to suppress cascading errors
}
```

Each `TypeInterner` entry also caches compact `TypeFlags` (`u8` bitfield): `IS_COPY`, `IS_NON_ESCAPING`, `NEEDS_DROP`, `CONTAINS_UNSAFE_CELL`, `IS_ZST`, `HAS_INFER`. That makes escaping checks (`E0410`), `Copy` checks, drop checks, and LLVM `readonly` soundness **O(1) bit tests**!

---

## 3. Type Compatibility & Coercions (`PROPOSED`)

Nominal typing for `struct`/`enum`; structural typing for tuples, arrays, views, raw pointers, and function pointers.

- **Exact match required** by default — **no implicit numeric widening**.
- **Narrow, non-transitive coercions only:**
  1. Never type `!` → any type `T`.
  2. `MutSlice[T]` → `Slice[T]` (downgrade exclusive view to shared view).
  3. `[T; N]` (via `let` or `inout` projection) → `Slice[T]` / `MutSlice[T]` (or explicit `.as_slice()` / `.as_mut_slice()`).
  4. Non-capturing closure (post-prototype) → `fn(...) -> R`.
- **No function overloading** by parameter type (eliminates SFINAE / exponential resolution).

---

## 4. Numeric Conversions (`ACCEPTED`)

- Implicit integer/float mixing is forbidden (`1i32 + 2i64` is `E0308`).
- **Default unconstrained integer literal: `i32`** (`ACCEPTED`, ADR-007).
- **Default unconstrained float literal: `f64`** (`PROPOSED`).
- Explicit casts use `expr as TargetType`:
  - `int as int`: truncate / sign-extend / zero-extend (deterministic, no UB).
  - `int as float` / `float as int`: IEEE 754 conversion; saturating `float as int` (NaN→0, out-of-range→MIN/MAX) avoids LLVM UB.
  - `bool as int`: `false`→0, `true`→1.
  - Pointer↔pointer and pointer↔integer casts allowed (deref requires `unsafe`).

---

## 5. Type Inference (`PROPOSED`)

**Local bidirectional Hindley–Milner (per function body only):**
- **Explicit top-level signatures:** Every `fn` parameter (plus `let`/`inout`/`sink`), `fn` return type, `struct` field, `enum` payload, and `const` requires an explicit type annotation.
- **Inside function bodies:** Union-find with path compression and union-by-rank (`InferVarId` cleared per function).
- **Explicit generic arguments:** `::[T]` (`ADR-007`) supplies turbofish-free instantiation hints (`parse::[i32](s)`) whenever inference needs disambiguation.
- **Occurs check:** Mandatory before binding `?a := T` so infinite cyclic types fail immediately.
- **Defaulting:** Remaining unconstrained `IntVar` → `i32` (`ACCEPTED`), `FloatVar` → `f64` (`PROPOSED`); other unresolved `InferVar` → `E0282`.

---

## 6. Generic Constraints, Escaping Bounds & Interface Resolution (`PROPOSED`)

- Interfaces (`interface Add[Rhs]`, `interface Hash`, `interface Eq`) use coherent, non-overlapping impls (orphan rule: either interface or type belongs to current module/package).
- **Escaping default for generic parameters:** Generic type params `T` default to **escaping** (`!IS_NON_ESCAPING`), so `Vec::[Slice[i32]]` and `Box::[Str]` are rejected in O(1) (`E0410`)! Non-escaping generic params require an explicit future opt-in (`non_escaping` bound, `DEFERRED`).
- **Static dispatch default:** Method lookup checks (1) inherent `impl` methods, (2) unique in-scope interface `impl`, (3) enclosing generic parameter bounds.
- **No negative bounds, no overlapping specialization, no HKTs, no backtracking solver:** Flat lookup `HashMap<(InterfaceId, TypeHead), ImplId>` with bounded depth (`MAX_SOLVE_DEPTH = 64`).

---

## 7. Generic Instantiation & Monomorphization (`ACCEPTED`, ADR-012)

- **Demand-driven:** Only instantiate `(DefId, canonical_type_args)` reachable from program entry points (`main`, exported `pub extern "C"` / library roots). Dead generic functions emit **zero** `AIR` and **zero** LLVM IR!
- **Canonical deduplication:** Global worklist/table keyed by `(DefId, canonical_type_args)` guarantees each unique instantiation is lowered and compiled at most once.
- **Instantiation depth guard:** Hard limit `MAX_MONO_DEPTH = 128` catches infinite polymorphic recursion cleanly.
- **`DEFERRED` (post-Jan 20):** Type-erased/dictionary-passing generics and layout-level code sharing across distinct nominal types with identical `(size, align, drop_glue)`. Revisit **only** if `B3` (`generic_heavy`) profiling demonstrates unacceptable LLVM IR bloat or compile time.

---

## 8. Recursive Types (`ACCEPTED`)

- Direct value recursion (`struct Node { next: Node }`) is rejected via 3-color DFS cycle detection (`O(V + E)`).
- Indirection breaks cycles cleanly (`Box[Node]`, `*mut Node`, or `Vec`/arena indices under MVS!).

---

## 9. Type Layout Computation (`PROPOSED`, cross-ref [ABI.md](ABI.md))

- Lazily memoized in `LayoutCache: HashMap<TypeId, Layout>` (`size`, `align`, `stride`, `niche`).
- **`#[repr(artha)]` (default):** Compiler may reorder struct fields by descending alignment to eliminate padding.
- **Niche optimization (`PROPOSED`, post-prototype):** `Option[Box[T]]` and `Option[NonNull[T]]` occupy 1 pointer word (null = `None`, non-null = `Some(ptr)`). *(No `Option[&T]` since safe stored references do not exist under ADR-006!)*
- **`#[repr(C)]`:** Preserves declaration order and System V AMD64 padding.
- **ZSTs:** `()` and empty structs have `size = 0, align = 1` (zero memory ops emitted in `AIR`).

---

## 10. Complexity & Pathological Compile-Time Guards

Normal checking complexity per function: `O(N · α(V))`.

| Pathological Construct | Risk | Artha Guard |
|---|---|---|
| Exponential inference trees (`f(f(f(...)))`) | Super-linear type blowup | Hash-consing + `MAX_TYPE_DEPTH = 256` + `MAX_TYPE_NODES` |
| Deep generic monomorphization chains (`A[B[C[...]]]`) | Exponential IR sent to LLVM 23 | Demand-driven + canonical dedup + `MAX_MONO_DEPTH = 128` |
| Recursive interface search | Backtracking stall | No overlap/backtracking, `MAX_SOLVE_DEPTH = 64`, memoized cache |
| Non-escaping view inside nested generic | Soundness bug | O(1) `IS_NON_ESCAPING` flag propagation (`E0410`) |
| Huge `match` exhaustiveness matrices | Exponential expansion | Column-heuristic specialization + cap |
| Massive `const` array types | OOM | Hard allocation cap with diagnostic |

---

## 11. Type Error Diagnostics (`PROPOSED`)

Stable error codes (`E0308` mismatch, `E0277` missing bound, `E0282` annotation needed, `E0072` recursive type, `E0410` non-escaping type stored in escaping slot), primary + secondary spans, and lazy type formatting (zero `String` allocations on success paths).
