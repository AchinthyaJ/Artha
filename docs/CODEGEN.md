# Code Generation Strategy (`CODEGEN.md`)

> **Status:** **`ACCEPTED` (ADR-004):** Prioritize locally installed **LLVM 23.1.5 C API** (`artha-cg-llvm`) via a minimal handwritten FFI shim. Preserve backend-independent `AIR` + `CodegenBackend` boundary. **Cranelift** and **custom native backend** are **`DEFERRED`**.
> Cross-references: [IR.md](IR.md), [ABI.md](ABI.md), [PORTABILITY.md](PORTABILITY.md), [PERFORMANCE.md](PERFORMANCE.md), [BENCHMARKS.md](BENCHMARKS.md), [DECISIONS.md](DECISIONS.md).

---

## 1. Backend Comparison

| Criterion | LLVM 23.1.5 C API (`ACCEPTED`) | Cranelift (`DEFERRED`) | Custom x86-64 Backend (`DEFERRED`) |
|---|---|---|---|
| Peak runtime performance | **Gold standard** (matches `rustc -O3`: SLP/loop auto-vec, LICM, GVN, AVX2/AVX-512, ThinLTO, PGO) | Typically 10–40% slower on tight numeric/SIMD/voxel loops | Likely 20–60% slower without multi-year optimizer |
| Clean compile speed | **Slow on `-O3`** (dominant bottleneck in `rustc`); moderate on `-O0` | **5–10× faster** codegen than LLVM; low RSS | Fastest possible |
| Offline availability on this host | **Verified installed locally** (`/usr/lib/libLLVM.so.23.1`, headers, zero Cargo deps!) | Requires crate download (not cached/installed locally) | Zero external deps |
| Dec 29 prototype effort | **Fast & clean** (~300–500 LOC `extern "C"` shim for minimal subset) | Fast if crates available | Very high bug risk (encoding, ABI, regalloc, ELF) |
| Cross-compilation | Full (`X86`, `AArch64`, `ARM`, `RISCV`, `WebAssembly`, etc.) | Good (`x86_64`, `aarch64`, `riscv64`) | Rewrite per ISA |
| DWARF debug info | Mature (`LLVMDIBuilderCreateCompileUnit` verified) | Basic / partial | From scratch |

---

## 2. Verified Local LLVM 23.1.5 Compatibility (2026-12-23)

Verified read-only on this machine prior to implementation:
- `llvm-config --version`: **`23.1.5`**
- `llvm-config --host-target`: **`x86_64-pc-linux-gnu`**
- `llvm-config --ldflags --libnames`: **`-L/usr/lib`**, **`libLLVM-23.so`** (single dynamic shared library; `--system-libs` empty — zero messy static archive lists!)
- Headers verified in `/usr/include/llvm-c/`: `Core.h`, `Target.h`, `TargetMachine.h`, `Analysis.h`, `DebugInfo.h`, `Object.h`, `Transforms/PassBuilder.h`, `lto.h`.
- Key exported symbols verified in `/usr/lib/libLLVM-23.so` (`@@LLVM_23.1`):
  - Context/Module/Builder: `LLVMContextCreate`, `LLVMModuleCreateWithNameInContext`, `LLVMCreateBuilderInContext`, `LLVMVerifyModule`.
  - **Opaque-pointer LLVM 23 APIs** (no legacy typed pointers!): `LLVMPointerTypeInContext`, `LLVMBuildLoad2`, `LLVMBuildGEP2`, `LLVMBuildInBoundsGEP2`, `LLVMBuildCall2`.
  - Attributes: `LLVMCreateEnumAttribute`, `LLVMAddAttributeAtIndex`.
  - New Pass Manager (`PassBuilder.h`): `LLVMCreatePassBuilderOptions`, `LLVMRunPasses(M, Passes, TM, Options)`.
  - Target/Emit: `LLVMInitializeX86{TargetInfo,Target,TargetMC,AsmPrinter}`, `LLVMGetTargetFromTriple`, `LLVMCreateTargetMachine`, `LLVMTargetMachineEmitToFile`, `LLVMTargetMachineEmitToMemoryBuffer`.
  - Debug info: `LLVMDIBuilderCreateCompileUnit`.
- **Important benchmark disclosure:** `rustc 1.98.1` embeds **LLVM 22.1.8**, whereas Artha links system **LLVM 23.1.5**. Every benchmark report ([BENCHMARKS.md](BENCHMARKS.md)) MUST explicitly record this version delta!

### Key LLVM 23 FFI Safety Rules (`artha-cg-llvm`)
- Dynamic link via `build.rs` emitting `cargo:rustc-link-search=native=/usr/lib` and `cargo:rustc-link-lib=LLVM-23` (no `llvm-sys`/`inkwell` Cargo dependency!).
- Isolate all `extern "C"` declarations in `artha-cg-llvm/src/sys.rs`, wrapped by safe RAII Rust types (`LlvmContext`, `LlvmModule`, `LlvmBuilder`, `LlvmTargetMachine`, `LlvmPassOptions`) whose `Drop` frees handles in exact reverse ownership order (`// SAFETY:` comments required per [AGENTS.md](../AGENTS.md)).
- Always call `LLVMVerifyModule` in debug, test, and `--verify-ir` builds — fail loudly on any invalid IR before running passes!
- Dispose all LLVM error strings via `LLVMDisposeMessage` to avoid leaks.

---

## 3. Pass Strategy & Critical Risk to 4× Clean Release (`ADR-004`)

Both **dev** and **release** builds initially go through `artha-cg-llvm` via `LLVMRunPasses`:
- **Dev (`--dev`):** `default<O0>` (or zero pass pipeline — verify `FastISel` + `LLVMCodeGenLevelNone`), fast register allocator.
- **Release (`--release`):** Expose `--llvm-passes=o0|lean|o2|o3` so Milestone 2/3 measures the exact compile-time vs runtime Pareto curve:
  - `o3`: `default<O3>` (parity baseline vs `rustc -O3`).
  - `o2`: `default<O2>`.
  - `lean`: hand-curated New Pass Manager string omitting redundant passes already done at `AIR` level (e.g., `function(instcombine,simplifycfg,gvn,licm,loop-vectorize,slp-vectorizer,sroa),cgscc(inline)` — exact pass string validated empirically in Milestone 3, never guessed!).

**Honest engineering warning:**
1. **Clean release 4× risk:** On `rustc -O3`, LLVM accounts for **50–80%** of wall time. Using LLVM 23 for Artha release means beating `rustc` by 4× requires **dramatically smaller IR input** (via `AIR` const-prop/DCE/BCE/inlining + demand-driven mono dedup + zero macro/trait bloat) **plus** pruned passes **plus** balanced parallel CGUs.
2. **Dev loop risk (consequence of deferring Cranelift):** Without Cranelift, cold dev edit-compile times pay LLVM context + TargetMachine + `FastISel` startup overhead. If Milestone 2 measurements show dev latency is poor, that triggers un-deferring `artha-cg-clif` cleanly behind `CodegenBackend`!
3. **Pivot trigger:** If Milestone 3 profiling proves LLVM itself exceeds 25% of `rustc` clean release wall time even with lean `AIR` and pruned passes, record the raw breakdown honestly and open a new ADR evaluating QBE / custom x86-64 backend / Cranelift optimization investment.

---

## 4. Lowering MVS & `panic=abort` Attributes Soundly (`ADR-006`, `ADR-014`)

**Mandatory rule:** Emit LLVM optimization attributes (`noalias`, `readonly`, `nonnull`) **only when their semantic preconditions are proven** by compiler analysis — never blindly from surface parameter syntax! Default to conservative attributes when proof is absent or incomplete (e.g., during early vertical slices).

| `AIR` Property | LLVM 23 Attribute Emitted (When Proven!) | Precondition Required |
|---|---|---|
| `inout T` param (pointer) | `noalias`, `nonnull`, `align(A)` | Exclusivity verified across caller/callee (no overlapping active projections, valid alignment, non-null) |
| `sink T` param (pointer) | `noalias`, `nonnull`, `align(A)` | Unique ownership proven transferred (no retained alias) |
| `let T` param (pointer) | `readonly`, `nonnull`, `align(A)` | Proven `!CONTAINS_UNSAFE_CELL` and no interior/foreign mutation path; **NEVER `noalias`**, because `f(a, a)` is legal! |
| `UnwindMode::Abort` | `nounwind` on functions + `noreturn` on panic traps | Suppresses unwind landing pads; note ELF64 `.eh_frame` CFI sections may still be emitted by LLVM/linker |
| Float ops | Strict IEEE 754 (no `fast` math flags by default) | Preserves deterministic cross-compiler differential checks |
| Overflow/shift | `Trap` (debug) via LLVM overflow intrinsics + branch to trap; `Wrap` (release) via plain `add`/`sub`/`mul` | Never emits `nsw`/`nuw` poison assumptions unless statically proven! |

---

## 5. Target Support, SIMD, LTO, PGO & Debug Info

- **Target support status:**
  - `x86_64-unknown-linux-gnu`: **verified** (ELF64, full System V AMD64 aggregate C ABI in `sysv.rs`, sanitizers).
  - `x86_64-pc-windows-msvc`: **Step 3 verified on `windows-latest` CI ([run 52933560536](https://github.com/AchinthyaJ/Artha/actions/runs/52933560536))** — COFF (`0x8664`), isolated Microsoft x64 classifier in `crates/artha-cg-llvm/src/win64.rs` (completely separate from `sysv.rs`):
    - Sizes `{1, 2, 4, 8}` pass and return as integer registers (`i8`/`i16`/`i32`/`i64` in GPR/`rax`), even for all-float structs (`F4`, `F8`, `Vec2f`).
    - All other non-zero sizes pass via `PassAbi::IndirectPtr` (plain `ptr align A` pointing to a fresh caller-owned aligned copy, **no** `byval` attribute — preserving MVS mutation isolation) and return via `PassAbi::IndirectSret` (`ptr sret(%T) align A` in `rcx`).
    - Identical Win64 rules apply to `extern "C"`, `#[no_mangle]`, and internal functions so Artha→C, C→Artha, and callbacks (`fn_addr`) match.
    - Non-`#[repr(C)]` structs, zero-sized types, tagged payload enums, `Slice`, and `GrowArray` are explicitly rejected on `extern "C"` boundaries; sanitizers remain disabled (`supports_sanitizers = false`).
  - `x86_64-apple-darwin`, `aarch64-apple-darwin`: **unsupported**; fail deterministically via `artha-cg-llvm/src/abi.rs` — never silently falling back to System V AMD64.
  - Cross-compilation from Linux is rejected (`ensure_native_host`). Target initialization is isolated per `TargetArch` (`sys::init_target`), LLVM version is queried via `LLVMGetVersion`, and LLVM's authoritative `DataLayout` is applied directly from `LLVMTargetMachine`. See [PORTABILITY.md](PORTABILITY.md).
- **CPU features:** Match `rustc` flags per Track A/B (`x86-64` baseline vs `x86-64-v3`/`native`, reported separately in [BENCHMARKS.md](BENCHMARKS.md)).
- **SIMD:** Post-prototype `simd[T; N]` lowers directly to LLVM `<N x T>` vectors.
- **LTO / PGO:** `DEFERRED` for Dec 29; opt-in `--lto=thin` via `lto.h` for Jan 20 comparison against `rustc -C lto=thin`.
- **Debug info:** `LLVMDIBuilder*` (`DEFERRED` past Dec 29 prototype; basic line spans first).
- **Object emission:** `LLVMTargetMachineEmitToFile` (or `EmitToMemoryBuffer`) producing ELF64 `.o`.

---

## 6. Backend Abstraction Boundary (`PROPOSED`)

```rust
pub trait CodegenBackend {
    fn name(&self) -> &'static str;
    fn compile_unit(
        &self,
        unit: &AirModule,
        ctx: &CodegenContext, // TypeInterner, LayoutCache, TargetSpec, OptConfig
    ) -> Result<ObjectArtifact, CodegenError>;
}
```

Invoked once **per CGU** (zero per-opcode dynamic dispatch). Guarantees `artha-cg-clif` (or a future custom backend) can be added later with zero edits to `artha-syntax`, `artha-sema`, or `artha-ir`.
