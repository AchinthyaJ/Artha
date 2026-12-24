# Architectural Decision Records (`DECISIONS.md`)

> Authoritative log of every major architectural decision for Artha. Statuses strictly follow [AGENTS.md](../AGENTS.md): `IMPLEMENTED`, `ACCEPTED`, `PROPOSED`, `UNRESOLVED`, `DEFERRED`.
> Never silently override an `ACCEPTED` record; append a superseding entry and escalate conflicts to the project owner.

---

### ADR-001: Compiler Host Language = Rust
- **Status:** `ACCEPTED`
- **Decision:** Implement the initial native compiler (`arthac`) in Rust (`rustc 1.98.1`), linked with `mold 3.0.0`.
- **Alternatives considered:** Retain `legacy-v0.1` bytecode VM; C/C++; Zig.
- **Rationale:** `legacy-v0.1` (3,366 LOC, boxed `Value` + `Rc<RefCell<...>>` VM) shares no reusable backend. Rust gives algebraic enums, exhaustive matching, thread-safe parallelism, compiler memory safety, and direct FFI to `libLLVM-23.so`. Zig is not installed locally; C/C++ increases memory-corruption risk on a 7-day prototype timeline.
- **Trade-offs:** Rust's own compile time for building `arthac` grows if heavy proc-macro/dep crates are added (mitigated by ADR-011).
- **Consequences:** All compiler crates use `#![deny(unsafe_code)]` except isolated `artha-cg-llvm` FFI, arena internals, and `mmap` modules.
- **Evidence:** Local environment verified `rustc 1.98.1`, `cargo 1.98.1`, `mold 3.0.0`; `legacy-v0.1` inspected (`artha-core/src/interpret.rs`, 1,837 LOC).
- **Reconsider if:** Language/stdlib stabilizes post-Jan 2027 and Stage 1 self-hosting begins.

---

### ADR-002: Native Codegen, Static Typing & No Mandatory GC
- **Status:** `ACCEPTED`
- **Decision:** Replace v0.1's dynamic bytecode VM with static typing, unboxed value layouts, native machine code generation, and no mandatory garbage collector.
- **Alternatives considered:** Tracing/JIT VM; dynamic language with type specialization; mandatory ARC.
- **Rationale:** Mandatory GC and boxed dynamic dispatch cannot reliably deliver within-1% Rust runtime parity, freestanding OS kernel support, or predictable latency.
- **Trade-offs:** Higher frontend engineering effort and clean break from dynamic `legacy/demos/*.artha`.
- **Consequences:** v0.1 demos remain archived in `legacy/demos/` only; no dynamic `Value` runtime.
- **Evidence:** Project mission; v0.1 `Value` enum inspection (`Rc<RefCell<...>>` + `HashMap` per frame).
- **Reconsider if:** Never (core project identity).

---

### ADR-003: Two-Level IR (`HIR` + Single SSA `AIR`)
- **Status:** `ACCEPTED`
- **Decision:** Use `AST` → `HIR` (desugared typed tree) → `AIR` (flat arena SSA CFG with block params, `PreSsa`/`Ssa` phases, verifier, binary serialization) → Backend IR.
- **Alternatives considered:** Direct AST→LLVM; 4-level pipeline (`AST→HIR→THIR→MIR→LIR`).
- **Rationale:** Eliminates redundant allocations/transforms while isolating MVS exclusivity/drop elaboration, IR verification, caching, `AIR` optimizations, and backend independence behind one narrow interface (`CodegenBackend`).
- **Trade-offs:** `AIR` carries both `PreSsa` (with `LocalAddr`/`Move`/`Drop`) and `Ssa` (verified, drop-free) phases.
- **Consequences:** Backends never inspect AST/HIR/MVS state; `comptime` and future backends (e.g., Cranelift) plug straight into `AIR`.
- **Evidence:** [IR.md](IR.md) design analysis.
- **Reconsider if:** A custom native backend is later added (justifying a separate machine `LIR`) or `PreSsa` complexity warrants splitting cleanly.

---

### ADR-004: Prioritize Local LLVM 23 C API Backend; Defer Cranelift
- **Status:** `ACCEPTED` (Cranelift integration `DEFERRED`)
- **Decision:** Build `artha-cg-llvm` directly on the locally installed **LLVM 23.1.5 C API** (`/usr/lib/libLLVM.so.23.1`, `/usr/include/llvm-c/*.h`) via a minimal handwritten `extern "C"` FFI shim (zero external crate downloads). Preserve backend-independent `AIR` + `CodegenBackend` trait. **Defer** Cranelift integration (`artha-cg-clif`) until post-Jan 20 or until measured dev compile times require it.
- **Alternatives considered:** Cranelift-first prototype + LLVM release; Cranelift-only; custom x86-64 backend; QBE/C emission; `inkwell`/`llvm-sys` crates.
- **Rationale:** Offline sandbox lacks network access for Cranelift or `inkwell` crates; `libLLVM-23.so` is already installed and verified locally (all 14+ core, opaque-pointer `*2`, `PassBuilder`, `TargetMachine`, and `DIBuilder` symbols exported under `@@LLVM_23.1`). A single LLVM backend cuts dual-backend maintenance cost during the 7-day prototype and directly delivers peak `-O3` / vectorization / AVX2 competitiveness for ≤1% Rust runtime parity.
- **Trade-offs:**
  - *Single backend simplicity* vs *heavier dev compiles*: LLVM initialization, IR building, and `FastISel`/`-O0` codegen are noticeably slower than Cranelift for incremental dev loops.
  - *4× clean release compile risk*: LLVM optimization dominates `rustc -O3` compile time; hitting 4× requires compact `AIR`, demand-driven mono dedup (ADR-012), and tuned pass pipelines (`--llvm-passes=o0|lean|o2|o3`).
  - *LLVM version skew*: Local `libLLVM-23.so` is **23.1.5**, while `rustc 1.98.1` embeds **LLVM 22.1.8** — benchmarks MUST disclose this delta!
- **Consequences:** 6 active crates initially (`artha-cg-clif` deferred); `artha-cg-llvm` links `-lLLVM-23` dynamically (`libLLVM.so.23.1` is 147 MiB); `LLVMVerifyModule` runs in debug/test builds; `--llvm-passes` exposes pass tuning; LLVM aliasing attributes (`noalias`/`readonly`) are emitted **only when proven**, never blindly from syntax.
- **Evidence:** Verified 2026-12-23 via `llvm-config --version --host-target --ldflags --libnames`, `/usr/include/llvm-c/`, and `nm -D --defined-only /usr/lib/libLLVM-23.so` (see [CODEGEN.md](CODEGEN.md) §2).
- **Reconsider if:** (a) Measured dev edit-compile loop is unacceptably slow (enable deferred Cranelift dev backend), OR (b) Jan 6–12 profiling proves LLVM itself exceeds 25% of `rustc` clean release wall time even with lean IR and pruned passes (evaluate custom/QBE/Cranelift investments).

---

### ADR-005: Handwritten Lexer, Recursive-Descent + Pratt Parser, Arenas & Interning
- **Status:** `ACCEPTED`
- **Decision:** Handwrite UTF-8 byte-slice SoA lexer and recursive-descent+Pratt parser allocating into contiguous arenas with `Symbol(u32)` interning.
- **Alternatives considered:** Parser generators (`lalrpop`, `pest`, `nom`); `Vec<char>` + `String`-per-token (v0.1 style).
- **Rationale:** Zero generator build time, zero backtracking, superior error recovery, cache-friendly memory layout, and >200–500 MB/s throughput.
- **Trade-offs:** Slightly more manual parser code (~1–2 KLOC).
- **Consequences:** Eliminates v0.1 lexer/parser panics and silent char dropping.
- **Evidence:** v0.1 `artha-core/src/lexer.rs` (`Vec<char>`, `unwrap()` overflow panic) and `parser.rs` (unbounded lookahead hack, no recovery).
- **Reconsider if:** Never for the core frontend (grammar stays LL(1)+Pratt without context-sensitive parsing).

---

### ADR-006: Mutable Value Semantics with Restricted Non-Escaping Projections (Option B)
- **Status:** `ACCEPTED`
- **Decision:** Adopt **Option B — Mutable Value Semantics (MVS)** with restricted, non-escaping projections (`let` shared, `inout` exclusive mutable, `sink` consuming), **explicit `move`** for non-copyable lvalues, deterministic reverse-order destruction (`Drop`), sound Law of Exclusivity aliasing rules, **zero implicit deep copies**, and explicit `unsafe` raw pointers (`*const T`, `*mut T`) for low-level programming. *(Call-site `inout` keyword dropped by `ADR-016`; `inout` remains required on `fn` signatures and all exclusivity checks are unchanged.)*
- **Alternatives considered:** Option A (affine ownership + named lifetime parameters `&'a T` stored in structs); full Rust NLL/Polonius; tracing GC (rejected, ADR-002); mandatory default ARC (fails ≤1% multi-threaded runtime target); unchecked manual default (unsound).
- **Rationale:** Eliminates named lifetime parameter syntax (`'a`) and complex CFG outlives solvers — **hypothesized** (not yet measured) to reduce frontend compile time and developer annotation burden — while keeping full spatial, temporal, and data-race safety and enabling LLVM `readonly`/`noalias` optimizations **strictly where provenance/exclusivity and `!CONTAINS_UNSAFE_CELL` are proven**.
- **Trade-offs:**
  - Safe references/views (`Slice[T]`, `MutSlice[T]`, `Str`) **cannot be stored in structs, enums, or heap containers** (`Vec[T]`, `Box[T]`). Graph/AST/parser-cursor structures must use indices/handles, owned values, arenas, or audited `unsafe` raw pointers.
  - Multi-parameter functions returning a view use a conservative join tying the output view to all input views (no per-parameter lifetime disambiguation).
  - Explicit `move` and call-site `inout` add small syntactic verbosity in exchange for crystal-clear ownership/mutation semantics and zero hidden copies.
- **Consequences:** No `RegionId`/lifetime parameters in `TypeInterner` or parser; `Option[Box[T]]` (not `Option[&T]`) illustrates niche optimization; Stage 8 implements definite-init, explicit-move, Law-of-Exclusivity, and non-escaping projection checks.
- **Evidence:** Comparative analysis in [MEMORY_MODEL.md](MEMORY_MODEL.md).
- **Reconsider if:** Real-world systems/OS/compiler workloads (including self-hosting) prove lack of stored borrowed views creates unacceptable ergonomics or copying overhead.

---

### ADR-007: Surface Syntax (`fn name`, `return`, `[T]`, `::[T]`, `i32` default, optional cond parens, mandatory braces)
- **Status:** `DEFERRED` (superseded by **`ADR-016`** — kept for historical record)
- **Decision:**
  1. Function definitions: `fn name(...) -> T { ... }` (drop v0.1 `fn.name`).
  2. Returns: `return expr;` (drop v0.1 `ans` keyword; keep implicit tail expression in blocks).
  3. Generic parameter declarations: `[T]` / `[T: Bound]`.
  4. Explicit generic arguments in expressions: `::[T]` (e.g., `foo::[i64](x)`, `Vec::[u8].new()`).
  5. Default unconstrained integer literal type: **`i32`** (matching Rust). Default float literal remains `f64` (`PROPOSED`).
  6. Control-flow condition parentheses: **optional** (`if cond { ... }` and `if (cond) { ... }` both valid for `if`, `elif`, `while`).
  7. Block braces `{ ... }`: **mandatory** on all control-flow and item bodies (no braceless single-statement `if`).
- **Alternatives considered:** Retain v0.1 `fn.name`/`ans`/`class.`/`i64` default; `<T>` angle brackets + turbofish `::<>`; mandatory parens; braceless bodies.
- **Rationale:** Preserves sound v0.1 elements (`//`, `{}` blocks, `if`/`elif`/`else`, `while`, `for..in`, `break`, `continue`, `import ... as`), eliminates `<` vs less-than parsing ambiguity completely, avoids dangling-else bugs via mandatory braces, and aligns with systems-language expectations. `::[T]` eliminates ambiguity between `f[T](x)` and array indexing `arr[i](x)`.
- **Trade-offs:** Breaks cosmetic compatibility with `legacy/demos/` (`fn.`, `ans`, `class.`, `a.t`). Optional parens create a minor style choice (enforced later by formatter if desired).
- **Consequences:** Parser lexes `::` (`ColonColon`) cleanly; grammar frozen in [SPEC.md](SPEC.md) §3–§4.
- **Evidence:** `legacy-v0.1` audit in [SPEC.md](SPEC.md) §2.
- **Reconsider if:** Only via explicit superseding ADR before v1.0.

---

### ADR-008: ABI Strategy (`x86_64-unknown-linux-gnu`, System V AMD64)
- **Status:** `ACCEPTED`
- **Decision:** Target System V AMD64 on `x86_64-unknown-linux-gnu` first, direct zero-marshaling `extern "C"` ABI, `#[repr(C)]` opt-in, unstable internal `extern "artha"` / `#[repr(artha)]` / mangling until v1.0.
- **Alternatives considered:** Retain v0.1 `libloading`+JSON C shim (rejected: massive overhead, reloads `.so` per call, leaks `*mut c_char`); commit to permanent stable Artha ABI at v0.1.
- **Rationale:** Direct C ABI matches OS/game/AI ecosystem expectations with zero overhead.
- **Trade-offs:** Internal dynamic libs cannot rely on stable Artha ABI until v1.0.
- **Consequences:** Defined in [ABI.md](ABI.md), including MVS `let`/`inout`/`sink` lowering rules; tested via paired `clang`+Artha ABI suite.
- **Evidence:** Verified v0.1 leak in `artha-core/src/interpret.rs:198-236` and `test_lib/src/lib.rs:20`.
- **Reconsider if:** Target OS shifts or v1.0 ABI stabilization begins.

---

### ADR-009: Layered Stdlib with Zero Mandatory Runtime
- **Status:** `ACCEPTED`
- **Decision:** Separate `core` (freestanding) → `alloc` → `sys` → `std`; remove HTTP, JSON, SQLite, templates from compiler/core.
- **Alternatives considered:** Monolithic batteries-included runtime (like v0.1 or Go).
- **Rationale:** Mandatory runtime breaks OS kernel/bare-metal goals, bloats binary size, and slows linking/compilation.
- **Trade-offs:** Apps explicitly import what they need.
- **Consequences:** Detailed in [STDLIB.md](STDLIB.md).
- **Evidence:** v0.1 pulled 95 crates including `rusqlite (bundled)` and `ureq` just to build the CLI.
- **Reconsider if:** Never (freestanding requirement is foundational).

---

### ADR-010: Linker Selection (`mold 3.0.0` Default)
- **Status:** `ACCEPTED`
- **Decision:** Invoke `mold 3.0.0` by default (fallback `ld.lld`, then `ld`) for both building `arthac` and linking emitted Artha binaries on Linux.
- **Alternatives considered:** GNU `ld` only; custom built-in linker (like Zig).
- **Rationale:** `mold` is already installed locally and links ELF64 orders of magnitude faster than GNU `ld` across 12 cores without building a custom linker.
- **Trade-offs:** External binary dependency (standard on Linux; fallback `ld.lld`/`ld` handles absence).
- **Consequences:** Controlled benchmarks (ADR-015 Track B) pass `-fuse-ld=mold` to `rustc`; standard Cargo track (Track A) records default Cargo linker.
- **Evidence:** Verified `mold 3.0.0` and `ld.lld` installed locally.
- **Reconsider if:** Self-contained cross-platform linking becomes a priority post-Jan 20.

---

### ADR-011: Flat, Minimal-Dependency Compiler Crate Graph
- **Status:** `ACCEPTED`
- **Decision:** **6 active crates** (`artha-cli`, `artha-driver`, `artha-syntax`, `artha-sema`, `artha-ir`, `artha-cg-llvm`; `artha-cg-clif` `DEFERRED` per ADR-004), banning `serde`, `clap` derive macros, `ureq`, `rusqlite`, and heavy proc-macro trees from compiler core.
- **Alternatives considered:** Single giant crate; 30+ micro-crates like `rustc`.
- **Rationale:** Minimizes Rust compiler build overhead and binary bloat while isolating LLVM C API FFI strictly in `artha-cg-llvm`.
- **Trade-offs:** Hand-parsing CLI flags, JSONL output, and LLVM `extern "C"` declarations takes ~150–350 LOC each.
- **Consequences:** Documented in [ARCHITECTURE.md](ARCHITECTURE.md) and [AGENTS.md](../AGENTS.md).
- **Evidence:** v0.1 `Cargo.lock` pulled 95 packages for a 3,366-LOC VM.
- **Reconsider if:** Crate compile time dominates developer iteration or Cranelift is un-deferred.

---

### ADR-012: Demand-Driven, Canonical-Deduplicated Monomorphization
- **Status:** `ACCEPTED` (erased generics & layout-level sharing `DEFERRED`)
- **Decision:** Instantiate generics **only on demand** (reachable from entry points/exports), keyed and deduplicated globally by `(DefId, canonical_type_args)`. **Defer** type-erased/dictionary-passing generics and layout-level code sharing.
- **Alternatives considered:** Eager per-module instantiation; immediate layout-level sharing; pure Java-style erasure (fails ≤1% runtime goal).
- **Rationale:** Simplest correct implementation delivering Rust-equivalent runtime speed (zero vtable overhead, full inlining/SIMD) while avoiding dead generic instantiations and duplicate LLVM IR.
- **Trade-offs:** Distinct types with identical ABI layout (e.g., `Vec::[u64]` vs `Vec::[i64]`) still generate separate code; large generic-heavy programs (`B3`) risk LLVM IR bloat.
- **Consequences:** Hard `MAX_MONO_DEPTH` (128) prevents infinite polymorphic recursion; `B3` specifically monitors raw vs deduplicated instantiation counts.
- **Evidence:** [TYPE_SYSTEM.md](TYPE_SYSTEM.md) §7 and [BENCHMARKS.md](BENCHMARKS.md) `B3`.
- **Reconsider if:** `B3` profiling during Milestone 2/3 shows duplicate layout instantiations are a top measured release-compile hotspot.

---

### ADR-013: Compile-Time Evaluation (`comptime`)
- **Status:** `DEFERRED` (basic `const` folding `PROPOSED` for Dec 29; full `comptime` interpreter `DEFERRED` post-Jan 20)
- **Decision:** Limit prototype to primitive `const` literal/arithmetic/boolean folding; defer full `comptime` interpreter over `AIR`.
- **Rationale:** Full `comptime` complicates caching, determinism, diagnostics, and threatens the 7-day prototype schedule.
- **Trade-offs:** No compile-time code generation in v0.2.
- **Reconsider if:** Post-Jan 20 milestone begins.

---

### ADR-014: Error Handling & Panic Strategy (`panic=abort` Prototype; Unwinding Reserved)
- **Status:** `ACCEPTED` (optional hosted unwinding `DEFERRED` / reserved)
- **Decision:** Use **`panic=abort`** for the prototype (and default for freestanding and release speed), emitting `nounwind` on generated LLVM functions and omitting unwind landing-pad tables (note: ELF64 `.eh_frame` CFI sections may still be emitted by LLVM/toolchain for debuggers/SysV ABI compliance). Reserve `UnwindMode { Abort, Unwind }` in `TargetSpec`/`OptConfig` and keep `AIR` terminator encoding extensible for optional hosted DWARF/Itanium unwinding in later releases. Recoverable errors use `Result[T, E]` + `?` (`PROPOSED` API).
- **Alternatives considered:** Implement DWARF unwinding in Dec 29 prototype; permanently forbid unwinding on hosted platforms.
- **Rationale:** Unwinding complicates CFG lowering (`Invoke`/`LandingPad`), increases binary size and LLVM compile time, and is unusable in kernels — yet reserving `UnwindMode` avoids painting future hosted ecosystems into a corner.
- **Trade-offs:** In-process panic catching is unavailable in the prototype (tests assert panics via subprocess exit status).
- **Consequences:** Zero unwind landing pads in `AIR` v0; `nounwind` enables tighter LLVM codegen.
- **Reconsider if:** Hosted library/GUI ecosystem requires in-process unwind isolation post-Jan 20.

---

### ADR-015: Dual-Track Benchmarking (Standard Cargo + Controlled Equivalent-Semantics)
- **Status:** `ACCEPTED`
- **Decision:** Report **two separate benchmark tracks** for every workload in [BENCHMARKS.md](BENCHMARKS.md):
  1. **Track A — Standard Cargo release:** unmodified `cargo build --release` defaults (realistic user comparison).
  2. **Track B — Controlled equivalent-semantics:** matched `rustc` (and/or matched Cargo profile) with identical `opt-level`, `panic=abort`, `target-cpu`, `linker=mold`, `lto`, `codegen-units`, and identical safety checks.
  Both tracks MUST record compiler versions (**including `libLLVM-23.so` 23.1.5 vs `rustc 1.98.1`'s LLVM 22.1.8**), exact optimization flags, CPU features, linker configurations, and **both** dependency-inclusive and workspace-only timings.
- **Alternatives considered:** Single cherry-picked comparison (either Cargo default only, or `-C target-cpu=native -C lto=fat -C codegen-units=1` only).
- **Rationale:** Track A reflects what real Rust developers experience out of the box; Track B isolates true compiler/IR/runtime engineering speed without apples-to-oranges flags. Reporting both prevents misleading claims!
- **Trade-offs:** Roughly doubles benchmark runtime (still fast on 12-core local machine).
- **Consequences:** `benchmarks/run.py` implements both tracks and fails if metadata or checksum verification is missing.
- **`IMPLEMENTED` measurement details (2026-12-23)** — The runner rotates clean build and execution order, isolates Cargo configuration, matches controlled code generation units and disables controlled LTO. It checks every executable against the same output bytes and records CPU time and peak RSS per invocation. See [reproduction steps](BENCHMARKS.md#running-the-five-inputs).
- **Evidence:** [BENCHMARKS.md](BENCHMARKS.md).
- **Reconsider if:** New `rustc` release changes default release profile settings (record versioned profile diff).

---

### ADR-016: Python-Style Indentation Syntax (Supersedes ADR-007)
- **Status:** `ACCEPTED`
- **Decision:**
  1. **Indentation-delimited blocks:** `:` followed by `NEWLINE` + `INDENT` ... `DEDENT` replaces `{}` on `fn`, `struct`, `enum`, `interface`, `impl`, `if`, `elif`, `else`, `while`, `for`, `loop`, `match`, `unsafe`, and `extern "C"`. No `;` line terminators (newlines terminate statements; implicit line continuation inside `(...)` and `[...]`). Spaces-only indentation (tab indentation rejected cleanly to avoid width ambiguity).
  2. **Variables:** `x = expr` (optional type `x: T = expr`) declares a **mutable** statically typed variable on first assignment in scope, or reassigns an existing mutable variable in the current/enclosing scope. **`const x = expr`** (or `const x: T = expr`) declares an immutable binding (reassigning or passing to `inout` fails with `E0384`).
  3. **Keywords & comments:** Keep `fn`, `struct`, `enum`, `interface`, `impl`, `return`, `if`, `elif`, `else`, `while`, `for`, `in`, `loop`, `break`, `continue`, `unsafe`, `extern`, `pub`, `as`, `true`, `false`, `const`, `inout`, `sink`, `move`, `match`, `where`, `import`, `type`, `self`, `Self`. Support `and`/`or`/`not` (preferred) alongside `&&`/`||`/`!`. Keep `//` and `/* ... */` comments (so `#` stays unambiguous for `#[repr(C)]` / `#[no_mangle]` attributes).
  4. **Struct literals:** `Point(x: 1, y: 2)` (no braces; LL(1) disambiguation via `Ident :` lookahead inside parens).
  5. **Call-site `inout` removed (refines `ADR-006` ergonomics only):** Callers write `move_point(pt, 4, 8)` while `inout` remains mandatory on `fn` signatures (`fn move_point(inout p: Point, ...):`). **All `ADR-006` safety guarantees** (explicit `move`, Law of Exclusivity `E0412`, `const` immutability `E0384`, non-escaping views, deterministic destruction) remain **100% unchanged**.
  6. **Preserved from `ADR-007`:** `[T]` generic params, `::[T]` explicit generic args, `i32` default unconstrained integer literal (`f64` float default), optional condition parens (`if cond:` and `if (cond):`).
- **Alternatives considered:** Retain `ADR-007` mandatory `{}` / `;` / `let` / call-site `inout`; switch to `def` and `#` comments (rejected to keep `#[attr]` clean and preserve systems-language familiarity).
- **Rationale:** Minimizes syntactic friction when writing algorithms while preserving full static typing, MVS safety, and negligible lexer/parser cost (`INDENT`/`DEDENT` stack runs in `O(B)`).
- **Trade-offs:**
  - *Implicit mutable declaration (`x = 1`)*: A typo like `totla = 1` inside a branch declares a new local instead of failing with `E0425` (classic Python trade-off accepted explicitly by project owner).
  - *No call-site `inout`*: Mutation is visible on the callee signature rather than at every call site (zero soundness impact — checked statically against callee signature!).
  - *Whitespace sensitivity*: Requires consistent spaces-only indentation (enforced cleanly by lexer).
- **Consequences:** Supersedes `ADR-007`; `artha-syntax` emits `Newline`/`Indent`/`Dedent` tokens; `artha-sema` tracks `const` vs mutable variables and checks `inout` exclusivity solely from callee signatures; `tests/` migrated to indentation syntax.
- **Evidence:** Explicit user decision 2026-12-23.
- **Reconsider if:** Superseded by `ADR-017` below.

---

### ADR-017: Artha v0.2 Type-First Beginner-Friendly Syntax & Human-Readable Diagnostics (Supersedes ADR-016)
- **Status:** `ACCEPTED` (ratified 2026-12-23; migration in progress — old `ADR-016` syntax remains what is `IMPLEMENTED` on `main` until Phase B commits land)
- **Decision:**
  1. **Indentation blocks:** Keep `:` + spaces-only `NEWLINE`/`INDENT`/`DEDENT` (no `{}` for blocks, no `;`). Braces `{}` are permitted **only** for map literals (`{"a": 1}`) and string interpolation (`"Hello, {name}!"`). Keep `//`, `/* ... */`, and `///` doc comments.
  2. **Type-first variable declarations & overrides:** Default aliases `int`=`i32`, `uint`=`u32`, `float`=`f64`, `bool`, `char`, `str` (owned UTF-8). Declarations: `int x = 10`, `int x:i8 = 10`, `float p:f32 = 12.5`, `const int MAX = 1024`, inferred `x = 10`, deferred init `int x` (definite-init enforced). No `let`/`var`. Overrides must match type family (`int`→signed ints, `uint`→unsigned ints, `float`→floats) and literal bounds. Variables are mutable by default; once established, a variable's type cannot change.
  3. **Functions & return inference:** Type-first params `fn add(int a, int b):` (no `->` syntax!). Non-recursive return types are inferred statically from `return` statements (void/`()` if none). Optional explicit return type goes **before** the name (`fn int add(int a, int b):`, `fn i64 factorial(int n):`, `extern "C": fn i32 puts(*const u8 text)`), required for recursive/mutual-recursive/foreign functions. Avoid unrestricted global return inference. `fn main():` returns `()` (exit 0) or `fn int main():` returns explicit exit code.
  4. **Conditions & loops:** Mandatory parens on `if(cond):`, `elif(cond):`, `while(cond):`, `match(expr):`, with `and`/`or`/`not` (short-circuit). Unified `for` loops replace `..`/`..=`: `for i in (n):`, `for i in (n, i++):`, `for i in (n, i += k):`, `for i in (start, end, i++):`, `for i in (start, end, i--):`, `for item in (collection):`. End is exclusive; single count `<= 0` runs 0 iterations; bounds evaluated once; zero/invalid-direction steps rejected; `continue` runs the loop update; statement-level `++`/`--` supported (no complex expression-value semantics).
  5. **Collections & arrays:** Fixed `int[5]`, multidimensional `int[16][16][16]`, growable `int[]` (`add`, `remove`, `clear`, `contains`, `.length`), bounds checks, non-escaping `Slice[T]`/`MutSlice[T]`.
  6. **Structs, enums, matching:** Type-first struct fields with optional defaults (`int health = 100`), methods directly inside `struct Name:` (`self`, `inout self`, `sink self`); `match(x): case pat: ... default:` with exhaustiveness (`E0510`) and no fall-through. Named struct construction `Player(name: "Alex", health: 75)`.
  7. **I/O & conversions:** Standard prelude `output(...)` (space-separated, trailing newline) and `input([prompt]) -> str`; explicit checked conversions `int(x)`, `uint(x)`, `float(x)`, `str(x)`. No `print()`/`println()`/`out <<`/`in >>` default syntax.
  8. **Stdlib namespace & imports:** Official namespace is `artha` (`import artha.core`, `import artha.io`, `import artha.math`, etc.) plus alias `import engine.graphics as gfx`. Implicit minimal core prelude.
  9. **Generics, interfaces, errors, strings, maps:** `[T]` generics with inference where possible + `::[T]` fallback (`ADR-012` preserved); `interface Drawable:` / `struct Cube implements Drawable:` / `fn render[T: Drawable](T object):` (static dispatch default); `Result[T, E]`, `Option[T]`, `try` propagation (no mandatory exceptions); `str` interpolation & multiline strings; `Map[K, V]` & `Set[T]`.
  10. **Visibility & aliases:** `pub`, private-by-default, `type BlockID = u16`.
  11. **MVS & safety unchanged:** `ADR-006` Option B (read-only default param, `inout` exclusive mut, `sink` + explicit `move`, deterministic `Drop`, non-escaping views, `unsafe:` gating, proven-only LLVM alias attrs) and `ADR-014` (`panic=abort`) remain **100% intact**.
  12. **Human-readable diagnostics:** Default output explains *what went wrong*, *why*, and *how to fix* (`Try: ...`) with highlighted spans in plain English while suppressing cascading errors; internal `[E0xxx]` codes stay preserved for tests, `--verbose-errors`, and JSON IDE output (`--diagnostics-json`).
- **Implementation choices flagged for transparency (pending override if desired):**
  - The original `PROPOSED` capacity tag for `str` is superseded by the single-threaded immutable handle in ADR-018.
  - Ambiguous `for i in (10, i--):` is rejected with a diagnostic suggesting `for i in (10, 0, i--):`.
  - `output(...)` parses as a normal `Call` expression and lowers via prelude I/O intrinsics until `interface` formatting lands (no special parser statement!).
  - Exact-width type names (`i8`, `i16`, `i32`, `i64`, `isize`, `u8`, `u16`, `u32`, `u64`, `usize`, `f32`, `f64`) remain directly usable alongside `int`/`uint`/`float` overrides.
- **Alternatives considered:** Retain `ADR-016` (`x: T`, `-> T`, `..`, `println`, `impl`-only methods). Rejected by language designer in favor of beginner readability without losing static typing, MVS safety, or native speed.
- **Trade-offs:**
  - *Return-type inference:* Restricted to local/non-recursive functions to keep compilation near-linear (`O(N)`).
  - *Type-first `T name` vs `ident = expr`:* Requires 1-token lookahead in parser (`TypeName ident` = decl, `TypeName(` = constructor/call), still LL(1)-fast with zero backtracking.
- **Consequences:** Supersedes `ADR-016` (and historical `ADR-007`). Phase A updates all specs; Phase B migrates lexer/parser/sema/diagnostics/tests/stdlib/benchmarks incrementally; Phase C adds `str`, `int[]`, `interface`, `try`, `Map`/`Set`, `artha.*` modules, concurrency.
- **Evidence:** Explicit language-designer specification 2026-12-23.
- **Reconsider if:** Only via explicit superseding ADR.

### ADR-018 — Hosted strings, interpolated output and integer arrays

- **Status** — `ACCEPTED` for the owner-approved ADR-017 subset, `IMPLEMENTED` in the native compiler. See [SPEC.md](SPEC.md) for limits.
- **Decision** — Load private Artha helpers only when the source uses the corresponding types or calls. Use ordinary HIR calls, structs, checked iteration and deterministic destruction. Keep helper names outside the source identifier namespace. No additional library or global runtime is required.
- **Ownership** — Named field initialization from an immutable `str` lvalue retains its storage. The original remains usable. This narrow exception to the explicit duplication rule in ADR-006 does not transfer ownership or copy the bytes. Each handle is dropped once. Static literals have a null owner. Heap input uses a checked, non-atomic count in the allocation header. These handles are restricted to single-threaded use. Other non-Copy owners still require explicit moves.
- **Trade-offs** — Requiring `move` for this field would reject the approved syntax. An implicit deep copy would allocate and duplicate input. Retaining shares storage at the cost of count updates and lifetime management. General shared ownership and thread-safe sharing remain `DEFERRED`.
- **Evidence** — `crates/artha-cli/tests/player.rs` exercises the original program in dev and optimized builds, comparison against Rust output, invalid input and diagnostics. No compile-time or runtime target is claimed.
- **`IMPLEMENTED` `artha.core` audit hardening (2026-12-24)** — Full core audit added signed `MIN / -1` and `MIN % -1` safety (`llvm.trap` in `Dev`, branchless `select` yielding `MIN`/`0` in release), `E0369` rejections for float `%` and unsupported aggregate comparisons, single-evaluation compound indexed assignments, `i64` growable-array indexing, `mono.rs` preservation of `type_aliases`/`consts` with caller instantiation spans, width-aware signed/bool/comparison `const` folding, `for` step-variable and negative-step checks, UTF-8 `char` output formatting, scientific-notation finite `f64` string formatting, pure-Artha overflow-checked `i64`/`u64` parsing with narrow target bounds checks, `\xNN` and nested-char-brace handling in `split_interp_str`, `same_bit_repr` in `AIR` verification, and zero-initialized `DirectKind::Two` coercion slots. Verified by `crates/artha-driver/tests/core_audit.rs` (53/53 workspace tests passing).
