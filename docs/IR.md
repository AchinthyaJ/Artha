# Intermediate Representations (`IR.md`)

> **Status:** `ACCEPTED` two-level IR (`ADR-003`), aligned with `ACCEPTED` MVS (`ADR-006`), `::[T]` / `i32` (`ADR-007`), demand-driven mono (`ADR-012`), `panic=abort` (`ADR-014`), and LLVM 23 C API priority (`ADR-004`). The native HIR and AIR pipeline is `IMPLEMENTED`. The design below includes proposed extensions.
> Cross-references: [ARCHITECTURE.md](ARCHITECTURE.md), [MEMORY_MODEL.md](MEMORY_MODEL.md), [TYPE_SYSTEM.md](TYPE_SYSTEM.md), [CODEGEN.md](CODEGEN.md).

### Hosted lowering (`IMPLEMENTED`, ADR-018)

The type checker lowers interpolated output to scoped HIR temporaries, print operations and calls to private Artha helpers. A growable integer literal builds an owned array and moves it out of the initializer. Iteration borrows the local array and advances the hidden index before the user body so `continue` makes progress. AIR uses existing calls and field addresses to drop a live owned field or `inout` value before storing its replacement.

---

## 1. Why Two Levels (`HIR` + `AIR`)

| Option | Verdict | Rationale |
|---|---|---|
| AST → LLVM IR directly | Reject | Mixes desugaring, MVS exclusivity, drop flags, and LLVM C API calls; breaks backend independence (ADR-004 requires preserving backend-independent IR!). |
| 4+ IRs (`AST→HIR→THIR→MIR→LIR`) | Reject | Excessive allocations/conversions slow clean builds and raise peak RSS. |
| **AST → `HIR` → `AIR` (typed SSA CFG) → Backend IR** | **`ACCEPTED` (ADR-003)** | Clean minimal split: MVS checking runs on `HIR` (or `AirPhase::PreSsa`), **one** verified SSA CFG (`AIR`) feeds optimization, caching, `comptime`, LLVM 23, and future Cranelift. |

---

## 2. `HIR` Summary (`PROPOSED`)

Compact arena tree (`HirId(u32)`), strictly typed (`TypeId`), desugared (`elif` → nested `if`, `for..in` → loop, compound assign → binary + assign, `?` → `match`, explicit `ParamMode::{Let, Inout, Sink}`, explicit `Move` nodes). Dropped immediately after `AIR` construction.

---

## 3. `AIR` (Artha IR) Data Design (`PROPOSED`)

Flat arena vectors per `AirFunction` — zero `Box`, zero `Rc`, zero `String` inside instructions:

```rust
pub enum UnwindMode { Abort /* Unwind reserved, DEFERRED (ADR-014) */ }

pub struct AirSig {
    pub params: Vec<AirParam>,        // (TypeId, ParamMode, alias_flags)
    pub ret: TypeId,
    pub abi: AbiKind,
    pub linkage: Linkage,
    pub unwind: UnwindMode,           // Always Abort in prototype
}

pub struct AirFunction {
    pub id: FuncId,
    pub sig: AirSig,
    pub phase: AirPhase,              // PreSsa | Ssa
    pub blocks: Vec<BlockData>,       // index = BlockId(u32)
    pub insts: Vec<InstData>,         // index = ValueId(u32)
    pub locals: Vec<LocalDecl>,       // stack slots (index = LocalId(u32))
    pub extra_args: Vec<ValueId>,     // flat operand pool
    pub spans: Vec<SpanId>,           // parallel cold side-table
    pub attrs: FnAttrs,               // inline hint, pure, cold, noreturn, unsafe_used
}
```

**Block parameters instead of phi nodes:** Maps 1:1 to Cranelift (future) and converts trivially to LLVM 23 `LLVMBuildPhi` + `LLVMAddIncoming` in one forward pass while preventing critical-edge phi bugs during CFG rewrites.

---

## 4. Instruction Set & Terminators (`PROPOSED`)

| Category | Instructions | Semantics / Notes |
|---|---|---|
| Constants | `ConstInt(u64, TypeId)`, `ConstFloat(u64, TypeId)`, `ConstBool(bool)`, `ConstZero(TypeId)`, `ConstFn(FuncId)`, `ConstGlobal(GlobalId)` | Typed constants; ZST produces `ConstZero(Unit)` |
| Integer ALU | `Add`, `Sub`, `Mul`, `SDiv`, `UDiv`, `SRem`, `URem`, `And`, `Or`, `Xor`, `Shl`, `LShr`, `AShr`, `Neg`, `Not` | Overflow tag: `Wrap` (release) or `Trap` (debug) |
| Float ALU | `FAdd`, `FSub`, `FMul`, `FDiv`, `FNeg` | IEEE 754; no unsafe fast-math by default |
| Comparisons | `ICmp(pred, a, b)`, `FCmp(pred, a, b)` | Produces `bool` |
| Conversions | `Trunc`, `ZExt`, `SExt`, `IntToFloat`, `FloatToIntSat`, `FloatCast`, `Bitcast`, `PtrToInt`, `IntToPtr` | Deterministic semantics ([TYPE_SYSTEM.md](TYPE_SYSTEM.md)) |
| Memory & Places | `LocalAddr(LocalId)`, `FieldPtr(base, field_idx)`, `ElemPtr(base, idx)`, `Load(ptr, align, flags)`, `Store(ptr, val, align, flags)`, `MemCopy(dst, src, len)`, `MemSet(dst, byte, len)` | `flags`: `readonly`/`noalias`/`volatile`/`atomic(Ordering)` |
| Aggregates | `ExtractField(val, idx)`, `InsertField(val, idx, v)`, `MakeEnum(tag, payload)` | Scalarizes small structs/views without forcing stack allocas |
| MVS / Safety | `Move(local)`, `Drop(local)` (eliminated before `Ssa`!), `BoundsCheck(idx, len)`, `Assert(cond, panic_kind)` | `Move`/`Drop` lowered cleanly during drop elaboration |
| Calls | `Call(FuncId, args)`, `CallIndirect(fn_ptr, args, abi)` | Direct ABI metadata ([ABI.md](ABI.md)) |
| Block params | `BlockParam(idx, TypeId)` | Entry value passed by predecessor terminator |

### Terminators (exactly one per `BlockData`)
`Jump(target, args)`, `Branch(cond, then_bb, then_args, else_bb, else_args)`, `Switch(scrutinee, cases, default_bb)`, `Return(val_or_void)`, `Unreachable`, `Trap(panic_kind)`.
*Reserved (`DEFERRED`, ADR-014):* No `Invoke`/`LandingPad` terminators in prototype (`UnwindMode::Abort` everywhere).

---

## 5. Type, MVS & Alias Metadata (`ADR-006`)

- **Parameter alias flags on `AirParam`** (set **only when proven** by Stage 8 MVS + `!CONTAINS_UNSAFE_CELL`, never blindly from syntax!):
  - `inout T` → `NOALIAS` (only once exclusivity is proven!).
  - `let T` (passed indirectly) → `READONLY` (only once `!CONTAINS_UNSAFE_CELL` and non-mutation are proven; **NOT `NOALIAS`** against other `let` params!).
  - `sink T` (passed indirectly/owned) → `NOALIAS` (only once unique ownership transfer is proven!).
- **Drop elaboration (`PreSsa` → `Ssa`):** Replaces `Drop(local)` with concrete `drop_fn(LocalAddr(local))` guarded by a stack `bool` drop flag only when moved conditionally across CFG branches. Zero `Move`/`Drop` pseudo-ops survive into `AirPhase::Ssa`.
- **Demand-driven mono (`ADR-012`):** Only reachable `(DefId, canonical_type_args)` instantiations enter `AirModule`; deduplicated globally.

---

## 6. Optimization Invariants (`ACCEPTED`)

Every `AIR` optimization pass **MUST** preserve:
1. Documented evaluation order ([SPEC.md](SPEC.md) §7: left-to-right; `rhs` before `lhs` on assignment) for all side-effecting ops.
2. Exact trap observability (do not hoist trapping `SDiv`/`BoundsCheck` across side effects or out of unexecuted branches).
3. Overflow semantics matching `AirOptMode` (`Trap` vs `Wrap`).
4. Strict SSA dominance and exact operand type equality.
5. `let` (`readonly`) vs `inout` (`noalias`) soundness invariants.

---

## 7. IR Verification (`ACCEPTED`)

`verify_function(func: &AirFunction, types: &TypeInterner) -> Result<(), Vec<VerifyError>>` runs always in debug, tests, fuzzing, and `--verify-ir`:
1. All IDs in bounds.
2. Valid terminator at end of every block; no mid-block terminators.
3. Block-param counts/types match every predecessor edge.
4. Operand types match opcode signatures exactly.
5. Entry block has 0 predecessors and matches `sig.params`.
6. Strict SSA dominance (Cooper–Harvey–Kennedy).
7. Zero residual `Move`/`Drop` in `AirPhase::Ssa`.
8. Zero `Infer`/`FloatVar`/`IntVar`/`Error` types leak past Stage 6.

---

## 8. Serialization & Caching (`PROPOSED`, post-Dec 29)

Compact binary `air1` format (magic + version + content hash + little-endian arrays, zero `serde`/JSON) for incremental cache (`target/artha-cache/<hash>.air`) and future `comptime`; `--emit-air` emits readable text form for golden tests and debugging.

---

## 9. Worked Lowering Examples (`PROPOSED`)

### Example 1: Non-Escaping `Slice[i64]` Sum with Bounds Check

**Source:**
```artha
pub fn sum_slice(xs: Slice[i64]) -> i64 {
    let mut total: i64 = 0;
    for i in 0..xs.len() {
        total += xs[i];
    }
    total
}
```

**Lowered `AIR` (`AirPhase::Ssa`, pre-optimization):**
```text
fn sum_slice(xs: {ptr<i64>, usize} [let: readonly]) -> i64 [nounwind] {
  bb0(v0: {ptr<i64>, usize}):
    v1: ptr<i64> = ExtractField v0, 0
    v2: usize    = ExtractField v0, 1
    v3: i64      = ConstInt 0 : i64
    v4: usize    = ConstInt 0 : usize
    Jump bb1(v4, v3)

  bb1(v5: usize, v6: i64):               // i = v5, total = v6
    v7: bool     = ICmp ULt v5, v2
    Branch v7, bb2(), bb3()

  bb2():
    v8: bool     = ICmp ULt v5, v2       // explicit bounds check (safe!)
    Branch v8, bb4(), bb5()

  bb4():
    v9: ptr<i64> = ElemPtr v1, v5        // offset = v5 * 8
    v10: i64     = Load v9, align=8, [readonly]
    v11: i64     = Add [wrap] v6, v10    // [trap] in debug
    v12: usize   = ConstInt 1 : usize
    v13: usize   = Add [wrap] v5, v12
    Jump bb1(v13, v11)

  bb5():
    Trap OutOfBounds

  bb3():
    Return v6
}
```
After `AIR` optimization (bounds-check elimination): `v8` matches dominating guard `v7`, collapsing `bb2`/`bb5` into `bb4` — zero runtime bounds-check overhead in the hot loop!

### Example 2: Explicit `move` & Conditional Drop

**Source:**
```artha
fn consume_or_drop(cond: bool, sink buf: Box[i64]) {
    if cond {
        take(move buf);
    }
    // if !cond, buf MUST be dropped here; if cond, MUST NOT double-free!
}
```

**`PreSsa` → `Ssa` drop elaboration:**
```text
fn consume_or_drop(cond: bool, buf: ptr<i64> [sink: noalias]) [nounwind] {
  bb0(v0: bool, v1: ptr<i64>):
    Branch v0, bb1(), bb2()

  bb1():
    Call take(v1)
    v2: bool = ConstBool false           // moved: skip drop
    Jump bb3(v2)

  bb2():
    v3: bool = ConstBool true            // still owned: drop
    Jump bb3(v3)

  bb3(v4: bool):
    Branch v4, bb4(), bb5()

  bb4():
    Call drop_box_i64(v1)
    Jump bb5()

  bb5():
    Return
}
```
Optimization collapses `bb2 → bb4` directly (eliminating the drop flag)!

---

## 10. Backend Lowering Interface (`PROPOSED`)

Backends implement one narrow trait (`CodegenBackend`, invoked once **per CGU**) accepting `&AirModule`, `&TypeInterner`, `&LayoutCache`, `&TargetSpec`, and returning ELF64 `.o` bytes + timing stats. Zero coupling from `artha-syntax`/`artha-sema`/`artha-ir` to LLVM.
