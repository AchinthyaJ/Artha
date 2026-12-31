# Compiler Architecture (`ARCHITECTURE.md`)

> **Status:** `ACCEPTED` host language (`ADR-001`), two-level IR (`ADR-003`), LLVM 23 C API priority / Cranelift deferred (`ADR-004`), MVS Option B (`ADR-006`), v0.2 type-first syntax & human-readable diagnostics (`ADR-017`, superseding `ADR-016`/`ADR-007`), 6-crate graph (`ADR-011`), demand-driven mono (`ADR-012`), `panic=abort` (`ADR-014`). Internal layouts are `PROPOSED`.
> Cross-references: [IR.md](IR.md), [TYPE_SYSTEM.md](TYPE_SYSTEM.md), [MEMORY_MODEL.md](MEMORY_MODEL.md), [CODEGEN.md](CODEGEN.md), [PORTABILITY.md](PORTABILITY.md), [PERFORMANCE.md](PERFORMANCE.md), [DECISIONS.md](DECISIONS.md).

---

## 1. Host Language & Minimal Crate Graph (`ACCEPTED` ADR-001 / `PROPOSED` ADR-011)

- **Host:** Rust (`rustc 1.98.1`, `mold 3.0.0`). `legacy-v0.1` (3,366 LOC dynamic bytecode VM) is archived on `legacy-v0.1` / `v0.1-legacy` and not reused.
- **6 active crates** (`ACCEPTED`, `ADR-011`; shallow, zero proc-macro/heavy deps; `artha-cg-clif` is **`DEFERRED`** per ADR-004):

```text
artha-cli         (hand-parsed CLI, --target, diagnostics renderer, exit codes)
  └── artha-driver (SourceMap, orchestrator, platform.rs linker/shim boundary, cache.rs, timings.rs)
        ├── artha-syntax   (lexer, parser, arena AST, Symbol(u32) interner, spans)
        ├── artha-sema     (name resolve, typecheck, HIR, MVS safety analysis, LayoutCache)
        ├── artha-ir       (AIR SSA CFG, verifier, basic opts, target.rs HostSpec/TargetSpec)
        └── artha-cg-llvm  (isolated LLVM C API FFI, abi.rs, sysv.rs, win64.rs)
```

Strict isolation rule: `artha-syntax`, `artha-sema`, and `artha-ir` have **zero** LLVM dependency or FFI code, keeping `AIR` completely backend-independent so Cranelift or a custom backend can plug into `CodegenBackend` later without touching the frontend.

---

## 2. Pipeline Overview

```mermaid
flowchart TD
    S1["1. Source Manager (mmap / Vec<u8>, FileId)"]
    S2["2. Lexer (handwritten byte scanner, :: token)"]
    S3["3. Parser (recursive descent + Pratt, [T] / ::[T])"]
    S4["4. AST (arena, NodeId u32)"]
    S5["5. Name Resolution (per-module scopes, DefId)"]
    S6["6. Type Checking (local bidirectional, TypeId, TypeFlags)"]
    S7["7. HIR (desugared typed tree, ParamMode, Move)"]
    S8["8. MVS Safety Analysis (init, explicit move, exclusivity, non-escape, drop)"]
    S9["9. AIR (demand-driven mono SSA CFG, verified, UnwindMode::Abort)"]
    S10["10. Optimization (AIR lightweight opts + LLVM 23 passes)"]
    S11["11. Codegen (artha-cg-llvm -> ELF64 .o; Cranelift DEFERRED)"]
    S12["12. Linking (mold 3.0.0 / ld.lld / ld)"]

    S1 --> S2 --> S3 --> S4 --> S5 --> S6 --> S7 --> S8 --> S9 --> S10 --> S11 --> S12
    D["Diagnostics Sink (Diagnostic, Span)"]
    S1 -.-> D
    S2 -.-> D
    S3 -.-> D
    S5 -.-> D
    S6 -.-> D
    S8 -.-> D
    S9 -.-> D
    S11 -.-> D
    S12 -.-> D
```

We intentionally collapse name resolution + type checking into one compact `HIR` pass and emit a **single** mid-level SSA IR (`AIR`) — no separate `THIR` or `LIR` layer.

---

## 3. Architectural Technique Evaluation

| Technique | Verdict | Rationale |
|---|---|---|
| Handwritten lexer & parser | `ACCEPTED` (ADR-005) | Zero generator build time, zero backtracking (`::[T]` + optional cond parens + mandatory braces), optimal error recovery. |
| Arena allocation | `ACCEPTED` | O(1) bulk drop per phase, contiguous cache locality, minimal `malloc`/`free` churn. |
| Symbol interning (`Symbol(u32)`) | `ACCEPTED` | O(1) identifier equality/hash; sharded/per-file interners merged post-parse. |
| Data-oriented design (SoA / `u32` IDs) | `ACCEPTED` | Avoids pointer-chased `Box<Expr>` trees; lowers peak RSS 2–4×. |
| SSA mid-level IR (`AIR`) | `PROPOSED` (ADR-003) | Block-param SSA form for const-prop/DCE/BCE/inlining, verification, caching, and backend independence. |
| Query-driven compilation (Salsa-style) | `DEFERRED` | Adds clean-build memoization overhead; use coarse phase parallelism + module interface hashes first. |

---

## 4. Detailed Stage Specification

Complexities use source bytes `B`, tokens `T`, AST nodes `N`, definitions `D`, IR instructions `I`, basic blocks `K`, and deduplicated instantiations `M`.

### Stage 1 — Source Management (`PROPOSED`)
- **In / Out:** File paths & CLI flags → `SourceMap` indexed by `FileId(u32)`.
- **Responsibilities:** Read or `mmap` (>1 MiB), validate UTF-8 once, canonicalize paths, compact `Span { file, start, end }` (12 bytes), lazy line-offset table built only when rendering diagnostics.
- **Parallel / Cache:** Parallel reads after import discovery; cache key = `(canonical_path, content_hash)`. **Complexity:** `O(B)`.

### Stage 2 — Lexical Analysis (`ACCEPTED` design)
- **In / Out:** `&[u8]` → SoA `TokenStream { kinds: Vec<TokenKind>, starts: Vec<u32>, lens: Vec<u16> }`.
- **Responsibilities:** ASCII fast-path lookup table, Python-style `NEWLINE`/`INDENT`/`DEDENT` stack (spaces-only; rejects tabs cleanly; implicit line continuation inside `()`/`[]`), `::` (`ColonColon`), keywords (`fn`, `return`, `const`, `and`, `or`, `not`, `inout`, `sink`, `move`, etc.), literals (no lifetime ticks — `'` always begins `char_lit`). Never panics or drops bytes.
- **Parallel / Cache:** Embarrassingly parallel per file. **Complexity:** `O(B)`.

### Stage 3 — Parsing (`ACCEPTED` design)
- **In / Out:** `TokenStream`, `&[u8]`, per-file interner → arena `Ast` + raw `Import` list.
- **Responsibilities:** LL(1) recursive-descent items/stmts + Pratt expressions; `[T]` generic params, `::[T]` explicit expr generic args, optional cond parens with mandatory braces (disallow bare top-level struct lit in `if`/`while` cond without parens). Error recovery via synchronization sets. **Bounded recursion & resource limits** (`MAX_PARSE_DEPTH`, `MAX_SOURCE_BYTES`, `MAX_TOKENS`, `MAX_ERRORS = 50/file`) ensure pathological inputs emit clean diagnostics instead of stack overflows.
- **Parallel / Cache:** Embarrassingly parallel per file. **Complexity:** `O(T)`.

### Stage 4 — Abstract Syntax Tree (`PROPOSED`)
- **Data structures:** Compact arena nodes (`≤ 24 bytes`) referenced by `u32` IDs; immutable (`Sync`) after Stage 3; freed immediately after Stage 7 (`HIR`). **Complexity:** `O(N)` space.

### Stage 5 — Name Resolution (`PROPOSED`)
- **In / Out:** Module `Ast`s → `ExportTable` + `ResMap` (`DefId` / `LocalId`).
- **Two sub-passes:** (a) parallel per-module declaration collection (builds module interface summary); (b) parallel body resolution (scopes, imports, visibility).
- **Errors:** Undefined name, duplicate def, private access, ambiguous import. **Complexity:** `O(N + D)`.

### Stage 6 — Type Checking (`PROPOSED`)
- **In / Out:** `Ast`, `ResMap`, `ExportTable` → `TypeInterner` (`TypeId` + `TypeFlags` bitfield) + typed expr/binding tables + resolved interface impls.
- **Responsibilities:** Explicit top-level signatures, local bidirectional HM inference (`i32` default `IntVar`, `f64` `FloatVar`), `::[T]` disambiguation, syntax-directed non-overlapping interface lookup, `match` exhaustiveness, lazy `LayoutCache`. **No lifetime solver!**
- **Parallel / Cache:** Parallel per function body. **Complexity:** Near-linear `O(N · α(N))` (guards in [TYPE_SYSTEM.md](TYPE_SYSTEM.md) §10).

### Stage 7 — High-Level IR (`HIR`) (`PROPOSED`)
- **Responsibilities:** Desugar `elif`, `for..in`, compound assigns, `?`, explicit `ParamMode::{Let, Inout, Sink}`, explicit `Move` nodes. **Free `Ast` memory immediately after.** **Parallel:** Per function. **Complexity:** `O(N)`.

### Stage 8 — MVS Memory Safety Analysis (`ACCEPTED` ADR-006 / `PROPOSED` impl)
- **In / Out:** `HirBody` + `TypeFlags` → verified ownership/projection status + `DropPlan`.
- **Responsibilities:** Definite-initialization, explicit-`move` enforcement on non-`Copy` lvalues (`E0401`), Law of Exclusivity (`let` vs `inout` overlap + disjoint field-path bitmasks, `E0412`), non-escaping projection/view validation (`E0410`, `E0411`) with conservative multi-param return join, `unsafe` boundary checks, reverse-order `Drop` insertion.
- **Data structures:** Inline `u64` bitsets for ≤64 locals + tiny active-projection stack. **Zero lifetime outlives graph or Polonius solver!**
- **Parallel:** Embarrassingly parallel per function. **Complexity:** `O(K · locals_words)` bounded bitset dataflow.

### Stage 9 — Mid-Level IR (`AIR`) (`PROPOSED` ADR-003 / `ACCEPTED` ADR-012)
- **In / Out:** Verified `HirBody` + `DropPlan` → `AirModule` (flat SSA CFG, `UnwindMode::Abort`).
- **Responsibilities:** Lower CFG to basic blocks + block params, drop elaboration (`PreSsa -> Ssa`, removes all `Move`/`Drop`), **demand-driven canonical-deduplicated monomorphization** (`ADR-012`, keyed by `(DefId, canonical_type_args)`), mandatory `verify_function`. **Free `HIR` memory after.**
- **Cache boundary:** Serialized binary `air1` per unit. **Complexity:** `O(M · I)`.

### Stage 10 — Optimization (`PROPOSED`, const-fold/prop/CSE/DCE/BCE/inlining/LICM/unrolling/escape-analysis `IMPLEMENTED`; auto-vectorization `IMPLEMENTED` at the LLVM level only)
- **AIR level:** `Debug` prunes dead blocks & trivial copies. `Release` (`Lean`/`O2`/`O3`) runs, in `artha-ir/src/opt.rs::optimize_module`, per function:
  **(a)** whole-module cost-model-gated function inlining (`inline_calls`, once, not iterated, before any per-function work), then
  **(b)** a bounded `(fold, propagate, CSE, DCE, branch-simplify)` fixpoint loop (`cleanup_to_fixpoint`, `MAX_ROUNDS = 8`, exits early once a round changes nothing — in practice 2 rounds fully collapse a propagated chain), then
  **(c)** loop-invariant code motion (`licm_fn`, once), and, only if it hoisted anything, **(b)** again (a hoisted value can unblock further folding/CSE/DCE), then
  **(d)** loop unrolling (`unroll_fn`, once, run *after* LICM so invariant code is already out of the loop and isn't duplicated once per unrolled copy), and, only if it unrolled anything, **(b)** again (the unrolled straight-line code typically has more to fold/CSE/DCE than the original loop did):
  1. `IMPLEMENTED` **constant folding** (`fold_constants`, runs first each round) — total, non-trapping `Add`/`Sub`/`Mul`/`BitAnd`/`BitOr`/`BitXor`/`Shl`/`LShr`/`AShr`/`Neg`/`Not`/`FAdd`/`FSub`/`FMul`/`FDiv`/`FNeg`/`ICmp`/`FCmp`/`Trunc`/`ZExt`/`SExt` with all-`Const*` operands are reduced to a single `Const*` in place, in increasing `ValueId` (def-before-use) order, so a chain of folds cascades within one round. `SDiv`/`UDiv`/`SRem`/`URem` are `DEFERRED` (div-by-zero and signed `MIN / -1` trap interaction, not yet reproduced in the optimizer); `IntToFloat`/`FloatToInt`/`FloatCast` are likewise deferred (`FloatToInt` is saturating — `llvm.fptosi.sat`/`fptoui.sat` — and reproducing that exactly is not yet done).
  2. `IMPLEMENTED` **constant/value propagation** (`simplify_fn`) — rewrites a `LoadLocal` of a local stored exactly once, in `bb0`, with no address ever taken, to reference the stored value directly (`int x = 5; int y = x + 1` turns `LoadLocal(x)` into a direct reference to `ConstInt(5)`), and folds `ExtractField(MakeStruct(...), idx)`. The next folding round then collapses the now-constant expression. Scoped to single-assignment, non-address-taken locals: a local reassigned in a loop/branch, or whose address escapes, is left alone — this is intentionally narrower than a full sparse-conditional-constant-propagation (`SCCP`) lattice over branches/loops, which is `PROPOSED`.
  3. `IMPLEMENTED` **common subexpression elimination** (`cse_fn`) — per basic block (no dominance analysis needed), a pure value-computing instruction that exactly recomputes an earlier instruction in the same block (same `InstKind` incl. operands, resolved through that block's substitutions so far, and same result `TypeId`) is rewritten to reuse the earlier value. Scoped to one block at a time; merging across blocks needs dominance and is `PROPOSED`. Reads through mutable storage (`LoadLocal`/`LoadElem`/`LoadLocalElem`/`SliceLoad`/`SliceFromLocal`/`SliceFromPtrLen`) are excluded — no alias analysis backs an assumption that two syntactically identical loads see the same value.
  4. `IMPLEMENTED` **dead code elimination** (`dce_fn`) — removes a pure instruction (same purity notion as CSE's `is_pure`, minus CSE's extra load exclusions — `dce_fn` *can* remove an unused load) with zero remaining uses, and a `StoreLocal` to a local that is never `LoadLocal`-read and never address-taken anywhere in the function (closing a real gap: `simplify_fn` alone bails out before its own dead-store cleanup when there is no `LoadLocal` anywhere to substitute). Iterates to its own per-function fixpoint internally, since removing a dead store can make the value it stored dead too.
  5. `IMPLEMENTED` **constant-branch simplification / bounds-check elimination** (`simplify_branches`) — folds a `Branch` whose condition is already a `ConstBool` into a `Jump`, then prunes every block no longer reachable from `bb0` (emptied and `Unreachable`-terminated in place, not removed — see below). This is what turns a folded bounds check (`idx >= len`, already reduced to `ConstBool` by `fold_constants` once both the index and the array's static length are compile-time constants) into an actual elimination: the guard disappears and the dead trap block is pruned with it. Only a compile-time-constant index is handled this way; range analysis for a provably-in-range *dynamic* index (e.g. a bounded loop induction variable) is `PROPOSED`.
  6. `IMPLEMENTED` **function inlining with a cost model** (`inline_calls`) — a callee is only *considered* if it is a single basic block ending in `Return` (no internal branches/loops — splicing a multi-block callee needs block-splitting/control-flow merging this module does not implement), every parameter is `ParamMode::Let` (`inout`/`sink` ownership semantics are not reasoned about), it is not `extern "C"`, and it is at or under 32 instructions. Among those candidates, a call site is actually inlined only if the callee is trivial (≤ 8 instructions — negligible duplication cost regardless of call count) or has exactly one call site module-wide (inlining is size-neutral-or-better there). A larger, multiply-called candidate is never inlined: duplicating it everywhere would trade a real compile-time/size cost for a payoff this module has no profiling data for (AGENTS.md §9). Candidates on a call-graph cycle (including direct self-recursion) restricted to the candidate set are excluded as callees. This pass deliberately leaves the now-dead original `AirFunction` in `module.fns` rather than removing it: `artha-cg-llvm`'s multi-CGU splitting indexes functions by raw `FuncId.0` as a dense vector position, so shrinking `module.fns` here would desynchronize that index for every later function — a correctness bug. Instead, every non-`pub`/`extern "C"`/`#[no_mangle]` function already gets `LLVMInternalLinkage`, and `default<O2>`/`default<O3>`'s `GlobalDCE` already strips an internal function with no remaining callers at the object-code level (confirmed by inspecting the emitted binary with `nm`/`objdump`) — reusing that existing, already-measured path instead of duplicating it.
  7. `IMPLEMENTED` **loop-invariant code motion** (`licm_fn`) — natural loops are found via real dominance (Cooper–Harvey–Kennedy iterative dominators over a reverse-postorder numbering, `compute_rpo`/`compute_idom`), not a block-id-range heuristic: a loop body's own nested control flow can allocate blocks with ids *larger* than the loop's own `exit` block (allocated before the body is lowered), so "contiguous id range" does not reliably describe a loop in this compiler's lowering. For each natural loop with exactly one predecessor outside its body (its preheader — more than one, or a loop shape without one, is left alone untouched), every instruction passing the same alias-free purity gate as CSE (`is_cse_eligible` — excludes every load; this module has no alias analysis) whose operands are all defined outside the loop (or already hoisted earlier in the same linear scan, so an invariant chain hoists together) is moved into the preheader, ahead of its terminator. Sound without a separate "control-equivalent to the header" proof: `AIR` has no phi nodes, so a value can only be used in a block its definition dominates, and the preheader dominates the whole loop by construction — moving a side-effect-free, non-trapping computation earlier (even to run on an iteration, or a loop entry, that would originally have skipped it) cannot be observed. Each loop header is processed once per call; nested loops (distinct headers) are each found and processed within the same pass, and because block instruction lists are read fresh rather than snapshotted, an inner loop's hoist into its own preheader can make that value additionally invariant with respect to an enclosing loop and get hoisted again in the same call, landing at the outermost valid preheader. A provably-safe-to-speculate-but-unproven-invariant shape (multiple external predecessors, operand defined by an excluded load) is simply left alone — no attempt at PRE or speculative hoisting past a possible side effect.
  8. `IMPLEMENTED` **loop unrolling** (`unroll_fn`) — scoped deliberately narrowly for a first sound implementation, every bail-out a checked precondition rather than a guess: the loop body (every block between the header's condition check and the back edge) must be a straight-line `Jump`-only chain with no internal branch (`linear_chain`) — covers both `while`'s single body block and `for`'s separate body/step blocks, but declines any loop with internal control flow, including — importantly — one that indexes an array/slice with a non-constant index, since that lowers its own internal bounds-check `Branch` into the body (the index isn't a literal constant pre-unroll, so this pass cannot fold that guard away first); the header's condition must be exactly `ICmp(SLt | ULt, LoadLocal(counter), ConstInt(bound))` (the common `i < n` form — `<=`/`>`/`>=`, the bound on the left, or a decrementing counter are left un-unrolled rather than risking an off-by-one); the counter's initial value (the unique preheader's last `StoreLocal` to it) must be `ConstInt`, and its per-iteration update must be exactly one `counter = counter + ConstInt(step)` in the body chain; and the trip count `(bound − init) / step` must divide evenly and be small (`≤ UNROLL_MAX_TRIP_COUNT = 8`, total unrolled size `≤ UNROLL_MAX_TOTAL_INSTS = 256`). Cloning itself is simple precisely because `AIR` locals are mutable storage, not SSA values: every loop-body local (the counter included) keeps the *same* `LocalId` across every unrolled copy — a `LoadLocal` always reads whatever the most recent `StoreLocal` to that id wrote, so correct "current value" semantics fall out of block/instruction sequencing alone, and only `ValueId`s need remapping per copy (reusing the inliner's `remap_for_inline` with an identity `LocalId` map). A trip count of exactly `0` is handled by retargeting the preheader straight to the loop's exit block, skipping header and body entirely.
  9. `IMPLEMENTED` **escape analysis** (`trace_nonescaping_write_only`, part of `dce_fn`) — a sound, narrowly-scoped refinement of `dce_fn`'s default "any `LocalAddr` ⇒ always live" fallback: when a local's address (`LocalAddr`) is taken, this traces where the resulting pointer flows, following `FieldAddr`/`PtrAdd` derivation chains, and proves it *never escapes* (never a `Call` argument, a `Return` value, the *value* operand of a `StorePtr`, or a `PtrToInt` operand) and is *never read back* (no `LoadPtr` anywhere derives from it). Any other or unrecognized use fails the proof and falls back to the existing conservative always-live treatment — fail-closed, like every other pass in this module. When the proof succeeds, every write through that pointer is unobserved by construction (the stack slot is about to disappear with nothing left to read it), so the `LocalAddr`, every `FieldAddr`/`PtrAdd` derived from it, and every `StorePtr` writing through it are all dead code, and the now-definitely-dead-again backing local (if also never `LoadLocal`-read) is eliminated along with them by the same fixpoint. This is deliberately *not* general heap-escape analysis (`Box`/`Vec` stack promotion): those types' `malloc`-backed methods (`stdlib/artha/alloc/box.artha`) are themselves multi-block Artha functions, invisible to the current single-block-only inliner, and would need either multi-block inlining or dedicated Box/Vec-intrinsic awareness — a materially larger and riskier undertaking left `PROPOSED`. Nor is it general stack-allocation promotion (SROA): it only proves specific writes through a non-escaping pointer are unobservable and removes them, it does not promote the local's value into registers the way real SROA would.
  10. `IMPLEMENTED` **auto-vectorization — at the LLVM level, not a new `AIR` pass.** `ReleaseO2`/`ReleaseO3` already run LLVM's own `default<O2>`/`default<O3>` pipelines, which include `loop-vectorize` and `slp-vectorizer`; `Lean`'s hand-curated pass string (`function(mem2reg,instcombine,simplifycfg,gvn,dce)`) deliberately omits them, trading vectorization for compile speed. Confirmed empirically, not just by reading the pass-pipeline strings: a 16-element `i32` array summed in a loop, filled with genuinely runtime-unpredictable values (read one per line from stdin via `parse_i32`, so neither this module's constant folding nor LLVM's own scalar-evolution closed-form reduction can collapse the loop away — both did, repeatedly, for array contents derived from a literal or a simple arithmetic sequence, which is *why* the test reads real stdin input instead) produces `paddd`/`movdqa` packed-`i32` SIMD instructions in the emitted object code at `O2`/`O3` and none at `Lean` (`crates/artha-driver/tests/const_fold.rs::auto_vectorization_is_present_at_o2_o3_and_absent_at_lean`, via `objdump`). A loop containing an un-folded runtime bounds check (any array access with a non-constant index) was *not* observed to vectorize in this testing — plausibly because the per-iteration trap branch blocks LLVM's vectorizer the same way it blocks this module's own `unroll_fn` (see above); not yet investigated further, since the backend behavior here is LLVM's, not this compiler's own.
  11. `PROPOSED` general dataflow constant propagation across branches/loops (`SCCP`), loop-range BCE for dynamic indices, SROA, and general heap-escape analysis (`Box`/`Vec` stack promotion).
  `is_pure` (shared by CSE and DCE) never merges or removes `Call`, `Print`, raw-pointer `LoadPtr`/`StorePtr`, any write (`StoreField`/`StoreElem`/`SliceStore`), `EnumTagAtPtr`, or `SDiv`/`UDiv`/`SRem`/`URem` (same trap-adjacent exclusion as `fold_constants`) — see `docs/DECISIONS.md` ADR-013.
- **LLVM level:** `LLVMRunPasses` (`o0`, `lean`, `o2`, `o3`) — see [CODEGEN.md](CODEGEN.md). **Complexity:** Bounded per function / bottom-up SCC inline order.

### Stage 11 — Machine Code Generation (`ACCEPTED` ADR-004)
- **In / Out:** Optimized `AirModule`, `TargetSpec`, `OptConfig` → ELF64 `.o` via `artha-cg-llvm` (`libLLVM-23.so` 23.1.5, opaque-pointer C API, `LLVMVerifyModule` in debug/test).
- **Parallel / Cache:** Per-CGU thread-local `LlvmContext` / `TargetMachine`; cacheable `.o` keyed by canonical `AIR` + target + LLVM version + flags.
- **Risk:** Primary compile-time bottleneck for **both** dev and release (Cranelift deferred). See [CODEGEN.md](CODEGEN.md) §3.

### Stage 12 — Linking (`ACCEPTED`, ADR-010, ADR-019)
Isolated behind `artha-driver/src/platform.rs`, validating `HostSpec` / `TargetSpec` capabilities before dispatching by `TargetOs`. On Linux `x86_64` (**verified**), invokes `mold 3.0.0` (fallback `ld.lld`, then `ld`) to link `.o` files + `core`/`std` + reachable native shims and C libs (or `-nostdlib` freestanding). On Windows `x86_64` (**Step 2 implemented, unverified pending `windows-latest` CI**), invokes discovered `clang.exe` targeting `x86_64-pc-windows-msvc` with `-fuse-ld=lld` (fallback default MSVC `link.exe`) and `-llegacy_stdio_definitions`, explicitly rejecting unimplemented `artha_sys` and POSIX libraries. macOS targets fail deterministically. See [PORTABILITY.md](PORTABILITY.md). **Complexity:** Near-linear in `.o` bytes and symbol count.

---

## 5. Concurrency & Cache Boundaries

```mermaid
flowchart LR
    P1["File A: Lex/Parse/AST"] --> R1["Parallel Decl Collect"]
    P2["File B: Lex/Parse/AST"] --> R1
    R1 --> IH["Cache Boundary 1: Module Interface Hash"]
    IH --> TC["Parallel Typecheck + HIR + MVS + AIR"]
    TC --> AC["Cache Boundary 2: Verified AIR Hash"]
    AC --> CG["Parallel CGU -> LLVM 23 -> .o"]
    CG --> OC["Cache Boundary 3: Object (.o) Hash"]
    OC --> LK["mold Link"]
```

Prototype begins single-threaded end-to-end; phase parallelism lands in Milestone 3 guided strictly by `--timings` data ([PERFORMANCE.md](PERFORMANCE.md)).
