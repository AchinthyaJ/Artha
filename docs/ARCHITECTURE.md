# Compiler Architecture (`ARCHITECTURE.md`)

> **Status:** `ACCEPTED` host language (`ADR-001`), two-level IR (`ADR-003`), LLVM 23 C API priority / Cranelift deferred (`ADR-004`), MVS Option B (`ADR-006`), v0.2 type-first syntax & human-readable diagnostics (`ADR-017`, superseding `ADR-016`/`ADR-007`), 6-crate graph (`ADR-011`), demand-driven mono (`ADR-012`), `panic=abort` (`ADR-014`). Internal layouts are `PROPOSED`.
> Cross-references: [IR.md](IR.md), [TYPE_SYSTEM.md](TYPE_SYSTEM.md), [MEMORY_MODEL.md](MEMORY_MODEL.md), [CODEGEN.md](CODEGEN.md), [PERFORMANCE.md](PERFORMANCE.md), [DECISIONS.md](DECISIONS.md).

---

## 1. Host Language & Minimal Crate Graph (`ACCEPTED` ADR-001 / `PROPOSED` ADR-011)

- **Host:** Rust (`rustc 1.98.1`, `mold 3.0.0`). `legacy-v0.1` (3,366 LOC dynamic bytecode VM) is archived on `legacy-v0.1` / `v0.1-legacy` and not reused.
- **6 active crates** (`ACCEPTED`, `ADR-011`; shallow, zero proc-macro/heavy deps; `artha-cg-clif` is **`DEFERRED`** per ADR-004):

```text
artha-cli         (hand-parsed CLI, diagnostics renderer, exit codes)
  └── artha-driver (SourceMap, orchestrator, parallelism, cache, CodegenBackend trait, mold invoke)
        ├── artha-syntax   (lexer, parser, arena AST, Symbol(u32) interner, spans)
        ├── artha-sema     (name resolve, typecheck, HIR, MVS safety analysis)
        ├── artha-ir       (AIR SSA CFG, verifier, basic opts, binary serialization)
        └── artha-cg-llvm  (isolated LLVM 23.1.5 C API FFI shim -> ELF64 .o)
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

### Stage 10 — Optimization (`PROPOSED`)
- **AIR level:** `Debug` prunes dead blocks & trivial copies; `Release` runs bounded const-fold/prop, DCE, loop-range BCE, small-function inlining, and simple SROA to shrink IR before LLVM 23 sees it.
- **LLVM level:** `LLVMRunPasses` (`o0`, `lean`, `o2`, `o3`) — see [CODEGEN.md](CODEGEN.md). **Complexity:** Bounded per function / bottom-up SCC inline order.

### Stage 11 — Machine Code Generation (`ACCEPTED` ADR-004)
- **In / Out:** Optimized `AirModule`, `TargetSpec`, `OptConfig` → ELF64 `.o` via `artha-cg-llvm` (`libLLVM-23.so` 23.1.5, opaque-pointer C API, `LLVMVerifyModule` in debug/test).
- **Parallel / Cache:** Per-CGU thread-local `LlvmContext` / `TargetMachine`; cacheable `.o` keyed by canonical `AIR` + target + LLVM version + flags.
- **Risk:** Primary compile-time bottleneck for **both** dev and release (Cranelift deferred). See [CODEGEN.md](CODEGEN.md) §3.

### Stage 12 — Linking (`ACCEPTED`, ADR-010)
- Invoke `mold 3.0.0` (fallback `ld.lld`, then `ld`) to link `.o` files + `core`/`std` + C libs (or `-nostdlib` freestanding). **Complexity:** Near-linear in `.o` bytes and symbol count.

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
