//! Semantics-preserving `AIR` optimization passes, run for every non-`Dev`
//! `OptLevel` (`lower_hir_with_overflow`).
//!
//! Four passes alternate to a bounded fixpoint in `optimize_module`:
//!
//! 1. **Constant folding** (`fold_constants`) — arithmetic/comparison/bitwise
//!    instructions with all-constant operands are reduced to `Const*` in
//!    place, in increasing `ValueId` (def-before-use) order, so a chain of
//!    folds cascades within a single pass.
//! 2. **Constant/value propagation** (`simplify_fn`) — eliminates
//!    single-definition non-address-taken `alloca` roundtrips, rewriting a
//!    `LoadLocal` of a `bb0`-stored local to reference its stored value
//!    directly (so `int x = 5; int y = x + 1` turns `LoadLocal(x)` into a
//!    direct reference to the `ConstInt(5)` definition), and folds
//!    `ExtractField(MakeStruct(...), idx)`.
//! 3. **Common subexpression elimination** (`cse_fn`) — within each basic
//!    block, a pure value-computing instruction (arithmetic/bitwise/compare/
//!    cast/field-or-slice-value-extraction/pure aggregate construction) that
//!    recomputes an earlier instruction's exact `(InstKind, result TypeId)`
//!    — operands included, resolved through this block's substitutions so
//!    far — is rewritten to reuse the earlier value instead.
//! 4. **Dead code elimination** (`dce_fn`) — a pure instruction (same
//!    purity notion as CSE, see below) with zero remaining uses is removed;
//!    a `StoreLocal` to a local that is never `LoadLocal`-read and never
//!    address-taken anywhere in the function is dead too, and removing it
//!    can make the value it stored dead in turn, so this iterates to a
//!    per-function fixpoint internally.
//!
//! Running fold then propagate then fold again is what makes constant
//! propagation *useful*: propagation alone only rewires which instruction a
//! use points at (`y = x + 1` becomes `Add(<ConstInt 5>, <ConstInt 1>, Wrap)`
//! structurally), it does not itself compute `6`. The next folding round
//! sees both operands are now `Const*` and reduces it, and since
//! `fold_constants` mutates in place while scanning in increasing index
//! order, a whole propagated chain (`x`, then `y = x + 1`, then `z = y * 2`,
//! ...) collapses to a single literal within that one round. CSE and DCE
//! then clean up whatever the fold/propagate rounds left behind (merged
//! duplicate expressions, now-unreachable producers of a folded-away use).
//! `optimize_module` loops `(fold, propagate, cse, dce)` per function until
//! none of the four changes anything, bounded at `MAX_ROUNDS` as a safety
//! net against any unforeseen non-terminating case.
//!
//! `fold_constants` only folds total operations with no trap interaction: by
//! the time `optimize_module` runs, `OverflowMode` is always `Wrap` (`Dev` is
//! the only level using `Trap`, and `Dev` skips the optimizer entirely — see
//! `lower_hir_with_overflow`), so wrapping `Add`/`Sub`/`Mul`/`Shl`/`LShr`/`AShr`
//! fold directly. `SDiv`/`UDiv`/`SRem`/`URem` are intentionally left unfolded:
//! division has a div-by-zero trap and a signed `MIN / -1` edge case tied to
//! `OverflowMode` at the HIR→AIR lowering stage (see `docs/DECISIONS.md`
//! core-audit entry on signed `MIN / -1`), and folding them correctly needs
//! that trap logic reproduced here; deferred to a follow-up pass.
//!
//! `simplify_fn` only propagates through locals stored exactly once, in
//! `bb0`, with no address ever taken (`LocalAddr`/`StoreField`/`StoreElem`/
//! `LoadLocalElem`/`SliceFromLocal`/`SliceStore`) — a local reassigned in a
//! loop or branch, or one whose address escapes, is left alone, so this is
//! intentionally narrower than a full sparse-conditional-constant-propagation
//! (`SCCP`) lattice over branches/loops; that's `PROPOSED`, not implemented
//! here (see `docs/ARCHITECTURE.md` Stage 10).
//!
//! `cse_fn` and `dce_fn` share the same conservative purity boundary, kept in
//! one place (`is_pure`): `Call`, `Print`, raw-pointer `LoadPtr`/`StorePtr`,
//! every write (`StoreField`/`StoreElem`/`SliceStore`), `EnumTagAtPtr` (reads
//! a tag through a pointer) and `SDiv`/`UDiv`/`SRem`/`URem` (same trap-adjacent
//! exclusion as `fold_constants`, for the same reason) are never merged or
//! removed regardless of their use count. `LoadLocal`/`LoadElem`/
//! `LoadLocalElem`/`SliceLoad`/`SliceFromLocal`/`SliceFromPtrLen` are left out
//! of CSE specifically (not purity — `dce_fn` can still remove an unused one):
//! two syntactically identical loads are not guaranteed to read the same value
//! if a store could occur between them, and this module does no alias
//! analysis to rule that out. `cse_fn` is scoped to one basic block at a time,
//! so it needs no dominance analysis; merging an expression across blocks is
//! `PROPOSED`, not implemented here.

use crate::{int_bits, AirFunction, AirModule, BlockData, BlockId, FloatCmp, InstData, InstKind, IntCmp, LocalId, OverflowMode, Terminator, ValueId};
use artha_sema::{FuncId, ParamMode, TypeId, TypeInterner};
use std::collections::HashMap;

/// Safety-net bound on rounds per function. In practice a propagated chain
/// fully collapses within 2 rounds (round 1 propagates, round 2 folds the
/// now-constant chain); every pass reports whether it changed anything, so
/// the loop exits as soon as a round is a no-op and only ever runs this many
/// rounds in a pathological case.
const MAX_ROUNDS: u32 = 8;

pub fn optimize_module(module: &mut AirModule, types: &TypeInterner) {
    inline_calls(module, types);
    for f in &mut module.fns {
        if !f.is_extern_c && !f.blocks.is_empty() {
            cleanup_to_fixpoint(f, types);
            if licm_fn(f) {
                // Hoisting can expose new opportunities (the hoisted value
                // may now sit next to an identical pre-loop computation, or
                // unblock further propagation/DCE), so clean up once more.
                cleanup_to_fixpoint(f, types);
            }
            // Unroll *after* LICM: invariant code is already out of the
            // loop, so it isn't duplicated once per unrolled copy.
            if unroll_fn(f) {
                cleanup_to_fixpoint(f, types);
            }
        }
    }
}

/// Instruction-count ceiling for a callee to be *considered* for inlining at
/// all, regardless of call-site count.
const INLINE_MAX_CALLEE_INSTS: usize = 32;
/// A callee at or under this size is inlined at every eligible call site:
/// the duplication cost is negligible wherever it appears.
const INLINE_ALWAYS_MAX_INSTS: usize = 8;

/// Whole-module function inlining, run once per `optimize_module` call (not
/// iterated to a fixpoint: that bounds the compile-time and code-size cost
/// by construction instead of letting inlining compound across rounds).
///
/// A callee is only ever *considered* if it is a single basic block ending
/// in `Return` (no internal branches or loops — splicing a multi-block
/// callee into the middle of a caller's block would need to split that
/// block and merge control flow, which this module does not implement),
/// every parameter is by-value (`ParamMode::Let` — `inout`/`sink` pointer
/// and ownership-transfer semantics are not reasoned about here), it is not
/// `extern "C"`, and it is at or under `INLINE_MAX_CALLEE_INSTS`
/// instructions.
///
/// Cost model — the actual gate on "effective areas" the caller asked for:
/// among those candidates, a function is only inlined if either
/// - it is trivial (`<= INLINE_ALWAYS_MAX_INSTS` instructions): duplicating
///   it costs almost nothing no matter how many call sites it has, or
/// - it has exactly one call site in the whole module: inlining it is
///   code-size-neutral-or-better, since the call overhead disappears and
///   the original body becomes dead weight codegen already discards (every
///   non-`pub`/`extern "C"`/`#[no_mangle]` function already gets
///   `LLVMInternalLinkage`, and `default<O2>`/`default<O3>`'s `GlobalDCE`
///   strips an internal function with no remaining callers — see
///   `artha-cg-llvm`). This pass deliberately does *not* also delete the
///   now-dead `AirFunction` itself: `artha-cg-llvm`'s multi-CGU splitting
///   indexes `unit.fns` by each function's own `FuncId.0` as a dense
///   position (`fn_owner_cgu[idx]`), so shrinking `module.fns` here would
///   silently desynchronize that index for every function after the one
///   removed — a correctness bug, not a cleanup. Leaving the dead
///   definition in `AIR` and letting the already-measured `LLVMInternalLinkage`
///   + `GlobalDCE` path remove it at the object-code level is both safer and,
///   per AGENTS.md §9, the only one of the two with actual measurement
///   behind it.
///
/// A larger, multiply-called function is never inlined: duplicating it at
/// every call site would trade a real compile-time and executable-size
/// cost for a payoff this module has no profiling data to justify
/// (AGENTS.md §9 — profile before optimizing).
///
/// Candidates that call each other in a cycle (direct or mutual recursion
/// restricted to the candidate set) are excluded as callees entirely —
/// inlining into a cycle has no fixpoint.
fn inline_calls(module: &mut AirModule, types: &TypeInterner) {
    let n = module.fns.len();
    let index_of: HashMap<FuncId, usize> = module.fns.iter().enumerate().map(|(i, f)| (f.id, i)).collect();

    let mut candidate = vec![false; n];
    for (i, f) in module.fns.iter().enumerate() {
        candidate[i] = !f.is_extern_c
            && f.blocks.len() == 1
            && matches!(f.blocks[0].term, Terminator::Return(_))
            && f.insts.len() <= INLINE_MAX_CALLEE_INSTS
            && f.params.iter().all(|p| p.mode == ParamMode::Let);
    }

    // Build a call-graph restricted to candidate->candidate edges, then
    // exclude any candidate on a cycle (self-recursion is a 1-node cycle).
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, f) in module.fns.iter().enumerate() {
        if !candidate[i] {
            continue;
        }
        for inst in &f.insts {
            if let InstKind::Call(callee, _) = &inst.kind {
                if let Some(&j) = index_of.get(callee) {
                    if candidate[j] {
                        adj[i].push(j);
                    }
                }
            }
        }
    }
    for (i, in_cycle) in detect_cycles(&adj).into_iter().enumerate() {
        if in_cycle {
            candidate[i] = false;
        }
    }

    let call_count = count_live_calls(module);

    let mut inlinable = vec![false; n];
    for i in 0..n {
        if !candidate[i] {
            continue;
        }
        let fid = module.fns[i].id;
        let size = module.fns[i].insts.len();
        let calls = *call_count.get(&fid).unwrap_or(&0);
        inlinable[i] = size <= INLINE_ALWAYS_MAX_INSTS || calls == 1;
    }
    if !inlinable.iter().any(|&b| b) {
        return;
    }

    let snapshots: HashMap<FuncId, CalleeSnapshot> = (0..n)
        .filter(|&i| inlinable[i])
        .map(|i| (module.fns[i].id, CalleeSnapshot::from(&module.fns[i])))
        .collect();

    for f in &mut module.fns {
        inline_into_fn(f, &snapshots);
    }
    let _ = types;
}

/// An owned, self-contained copy of an inlinable callee's single block, used
/// as the splice source for every call site that inlines it. The callee's
/// own `AirFunction` is deliberately left in `module.fns`, dead body and
/// all — see `inline_calls`'s doc comment for why removing it here would be
/// unsafe (it would desynchronize `artha-cg-llvm`'s multi-CGU `FuncId`
/// indexing), and why it is unnecessary (codegen's own `LLVMInternalLinkage`
/// + `GlobalDCE` already strips it at the object-code level once it has no
/// remaining callers, which inlining guarantees here).
struct CalleeSnapshot {
    locals: Vec<crate::AirLocal>,
    insts: Vec<InstData>,
    block_insts: Vec<ValueId>,
    ret: Option<ValueId>,
}

impl CalleeSnapshot {
    fn from(f: &AirFunction) -> Self {
        let term = match &f.blocks[0].term {
            Terminator::Return(v) => *v,
            _ => unreachable!("inline candidates are required to end in Return"),
        };
        CalleeSnapshot {
            locals: f.locals.clone(),
            insts: f.insts.clone(),
            block_insts: f.blocks[0].insts.clone(),
            ret: term,
        }
    }
}

/// Splices every call site in `f` whose callee has a snapshot in-place,
/// replacing the `Call` with a copy of the callee's instructions (with
/// `Param(i)` references resolved directly to the call's `i`-th argument —
/// no instruction is emitted for them) and remapping every other instruction
/// through a fresh `ValueId`/`LocalId` namespace via `remap_for_inline`.
fn inline_into_fn(f: &mut AirFunction, snapshots: &HashMap<FuncId, CalleeSnapshot>) {
    if f.blocks.is_empty() {
        return;
    }
    // (old call ValueId) -> (its replacement, in f's final namespace).
    let mut global_subst: HashMap<ValueId, ValueId> = HashMap::new();

    for bi in 0..f.blocks.len() {
        // Collect call sites from the block's *current* instruction list,
        // then splice from the highest position down so earlier positions
        // in the same block stay valid as later ones grow the list.
        let mut sites: Vec<(usize, ValueId, FuncId, Vec<ValueId>)> = Vec::new();
        for (pos, &vid) in f.blocks[bi].insts.iter().enumerate() {
            if let InstKind::Call(callee, args) = &f.insts[vid.0 as usize].kind {
                if snapshots.contains_key(callee) {
                    sites.push((pos, vid, *callee, args.clone()));
                }
            }
        }
        sites.sort_by(|a, b| b.0.cmp(&a.0));

        for (pos, call_vid, callee, args) in sites {
            let snap = &snapshots[&callee];
            let local_base = f.locals.len() as u32;
            let local_map: Vec<LocalId> = (0..snap.locals.len() as u32).map(|k| LocalId(local_base + k)).collect();
            for l in &snap.locals {
                f.locals.push(crate::AirLocal {
                    id: local_map[l.id.0 as usize],
                    ty: l.ty,
                    is_inout_ptr: l.is_inout_ptr,
                });
            }

            let mut val_map: Vec<ValueId> = Vec::with_capacity(snap.insts.len());
            let mut new_insts: Vec<ValueId> = Vec::with_capacity(snap.insts.len());
            for (si, inst) in snap.insts.iter().enumerate() {
                if let InstKind::Param(p) = inst.kind {
                    val_map.push(args[p as usize]);
                    continue;
                }
                let mut kind = inst.kind.clone();
                remap_for_inline(&mut kind, &val_map, &local_map);
                let new_vid = ValueId(f.insts.len() as u32);
                f.insts.push(InstData { kind, ty: inst.ty });
                val_map.push(new_vid);
                // Only instructions the callee's own block actually listed
                // (i.e. every non-`Param` one) become part of the spliced
                // sequence; `Param` contributes no instruction at all.
                if snap.block_insts.contains(&ValueId(si as u32)) {
                    new_insts.push(new_vid);
                }
            }

            let replacement = match snap.ret {
                Some(ret_si) => val_map[ret_si.0 as usize],
                None => {
                    let unit_vid = ValueId(f.insts.len() as u32);
                    f.insts.push(InstData { kind: InstKind::ConstUnit, ty: f.insts[call_vid.0 as usize].ty });
                    new_insts.push(unit_vid);
                    unit_vid
                }
            };
            global_subst.insert(call_vid, replacement);

            f.blocks[bi].insts.splice(pos..=pos, new_insts);
        }
    }

    if global_subst.is_empty() {
        return;
    }
    let max_idx = f.insts.len();
    let mut subst: Vec<Option<ValueId>> = vec![None; max_idx];
    for (old, new) in &global_subst {
        subst[old.0 as usize] = Some(*new);
    }
    for inst in &mut f.insts {
        rewrite_inst_operands(&mut inst.kind, &subst);
    }
    for b in &mut f.blocks {
        match &mut b.term {
            Terminator::Branch { cond, .. } => *cond = resolve(&subst, *cond),
            Terminator::Return(Some(v)) => *v = resolve(&subst, *v),
            _ => {}
        }
    }
}

/// Remaps every `ValueId` operand of `kind` from the callee-local snapshot
/// index space to `val_map[index]` (always already populated: `AIR` is
/// strict def-before-use, so any operand of snapshot instruction `si` is an
/// earlier snapshot index), and every `LocalId` operand through `local_map`.
/// Exhaustive over `InstKind` so the compiler itself catches a missed
/// variant if one is ever added.
fn remap_for_inline(kind: &mut InstKind, val_map: &[ValueId], local_map: &[LocalId]) {
    let rv = |v: &mut ValueId| *v = val_map[v.0 as usize];
    let rl = |l: &mut LocalId| *l = local_map[l.0 as usize];
    match kind {
        InstKind::ConstInt(_)
        | InstKind::ConstFloat(_)
        | InstKind::ConstBool(_)
        | InstKind::ConstUnit
        | InstKind::ConstBytes(_)
        | InstKind::FnAddr(_)
        | InstKind::Param(_) => {}
        InstKind::LoadLocal(lid) | InstKind::LocalAddr(lid) => rl(lid),
        InstKind::StoreLocal(lid, v) => {
            rl(lid);
            rv(v);
        }
        InstKind::StoreField(lid, _, v) => {
            rl(lid);
            rv(v);
        }
        InstKind::StoreElem { local, index, value, .. } => {
            rl(local);
            rv(index);
            rv(value);
        }
        InstKind::FieldAddr(v, _, _) => rv(v),
        InstKind::LoadPtr(v, _) => rv(v),
        InstKind::StorePtr(a, b) => {
            rv(a);
            rv(b);
        }
        InstKind::PtrAdd(a, _, b) => {
            rv(a);
            rv(b);
        }
        InstKind::PtrToInt(v) | InstKind::IntToPtr(v) => rv(v),
        InstKind::MakeStruct(_, vals) | InstKind::MakeArray(_, vals) => {
            for v in vals {
                rv(v);
            }
        }
        InstKind::ExtractField(v, _, _) => rv(v),
        InstKind::LoadElem { base, index, .. } => {
            rv(base);
            rv(index);
        }
        InstKind::LoadLocalElem { local, index, .. } => {
            rl(local);
            rv(index);
        }
        InstKind::SliceFromLocal { local, .. } => rl(local),
        InstKind::SliceFromPtrLen { ptr, len } => {
            rv(ptr);
            rv(len);
        }
        InstKind::SliceLen(v) | InstKind::SlicePtr(v) => rv(v),
        InstKind::SliceLoad { slice, index, .. } => {
            rv(slice);
            rv(index);
        }
        InstKind::SliceStore { slice_local, index, value, .. } => {
            rl(slice_local);
            rv(index);
            rv(value);
        }
        InstKind::MakeEnum { fields, .. } => {
            for v in fields {
                rv(v);
            }
        }
        InstKind::ExtractEnumTag { val, .. } => rv(val),
        InstKind::ExtractEnumField { val, .. } => rv(val),
        InstKind::EnumTagAtPtr { ptr, .. } => rv(ptr),
        InstKind::EnumFieldAddr { ptr, .. } => rv(ptr),
        InstKind::Print { args, .. } => {
            for v in args {
                rv(v);
            }
        }
        InstKind::Add(a, b, _)
        | InstKind::Sub(a, b, _)
        | InstKind::Mul(a, b, _)
        | InstKind::SDiv(a, b)
        | InstKind::UDiv(a, b)
        | InstKind::SRem(a, b)
        | InstKind::URem(a, b)
        | InstKind::BitAnd(a, b)
        | InstKind::BitOr(a, b)
        | InstKind::BitXor(a, b)
        | InstKind::Shl(a, b, _)
        | InstKind::LShr(a, b, _)
        | InstKind::AShr(a, b, _)
        | InstKind::FAdd(a, b)
        | InstKind::FSub(a, b)
        | InstKind::FMul(a, b)
        | InstKind::FDiv(a, b)
        | InstKind::ICmp(_, a, b)
        | InstKind::FCmp(_, a, b) => {
            rv(a);
            rv(b);
        }
        InstKind::Neg(v)
        | InstKind::Not(v)
        | InstKind::FNeg(v)
        | InstKind::Trunc(v)
        | InstKind::ZExt(v)
        | InstKind::SExt(v)
        | InstKind::IntToFloat(v, _)
        | InstKind::FloatToInt(v, _)
        | InstKind::FloatCast(v) => rv(v),
        InstKind::Call(_, vals) => {
            for v in vals {
                rv(v);
            }
        }
    }
}

/// Standard worklist cycle detection (3-color DFS) over the candidate-only
/// call graph `adj`; returns, per node, whether it sits on any cycle.
fn detect_cycles(adj: &[Vec<usize>]) -> Vec<bool> {
    #[derive(Clone, Copy, PartialEq)]
    enum Color {
        White,
        Gray,
        Black,
    }
    fn visit(u: usize, adj: &[Vec<usize>], color: &mut [Color], in_cycle: &mut [bool], stack: &mut Vec<usize>) {
        color[u] = Color::Gray;
        stack.push(u);
        for &v in &adj[u] {
            match color[v] {
                Color::White => visit(v, adj, color, in_cycle, stack),
                Color::Gray => {
                    if let Some(pos) = stack.iter().position(|&x| x == v) {
                        for &w in &stack[pos..] {
                            in_cycle[w] = true;
                        }
                    }
                }
                Color::Black => {}
            }
        }
        stack.pop();
        color[u] = Color::Black;
    }
    let n = adj.len();
    let mut color = vec![Color::White; n];
    let mut in_cycle = vec![false; n];
    for i in 0..n {
        if color[i] == Color::White {
            let mut stack = Vec::new();
            visit(i, adj, &mut color, &mut in_cycle, &mut stack);
        }
    }
    in_cycle
}

/// Counts module-wide `Call` sites per `FuncId`, walking each block's own
/// instruction list rather than `f.insts` directly: `inline_into_fn` leaves
/// an inlined call's original `Call` behind as an orphaned, unreferenced
/// slot in `f.insts` (removing it outright would renumber every later
/// `ValueId`), so scanning `f.insts` would still count it as live.
fn count_live_calls(module: &AirModule) -> HashMap<FuncId, u32> {
    let mut call_count: HashMap<FuncId, u32> = HashMap::new();
    for f in &module.fns {
        for b in &f.blocks {
            for &vid in &b.insts {
                if let InstKind::Call(callee, _) = &f.insts[vid.0 as usize].kind {
                    *call_count.entry(*callee).or_insert(0) += 1;
                }
            }
        }
    }
    call_count
}

/// Runs the value-level cleanup passes (fold, propagate, CSE, DCE) plus
/// constant-branch simplification to a bounded per-function fixpoint. Shared
/// by the pre-`LICM` pass and, if `LICM` hoisted anything, a second pass
/// afterward (hoisting can expose new folding/CSE opportunities: the hoisted
/// instruction may now sit next to an identical pre-loop computation).
fn cleanup_to_fixpoint(f: &mut AirFunction, types: &TypeInterner) {
    for _ in 0..MAX_ROUNDS {
        let folded = fold_constants(f, types);
        let propagated = simplify_fn(f);
        let csed = cse_fn(f);
        let eliminated = dce_fn(f);
        let branches = simplify_branches(f);
        if !folded && !propagated && !csed && !eliminated && !branches {
            break;
        }
    }
}

/// Instructions that may never be merged (`cse_fn`) or removed as unused
/// (`dce_fn`) regardless of use count — see the module doc comment for why
/// each is excluded. Writes (`StoreLocal` excepted — see `dce_fn`, which
/// gives it its own, local-liveness-aware rule) are side effects by
/// definition; the rest are read/trap-adjacent instructions this module
/// does no alias or trap analysis for.
fn is_pure(kind: &InstKind) -> bool {
    !matches!(
        kind,
        InstKind::Call(..)
            | InstKind::FnAddr(..)
            | InstKind::Print { .. }
            | InstKind::LoadPtr(..)
            | InstKind::StorePtr(..)
            | InstKind::StoreField(..)
            | InstKind::StoreElem { .. }
            | InstKind::SliceStore { .. }
            | InstKind::EnumTagAtPtr { .. }
            | InstKind::SDiv(..)
            | InstKind::UDiv(..)
            | InstKind::SRem(..)
            | InstKind::URem(..)
    )
}

/// Masks `v` to the low `bits` bits (`bits == 0` is treated as a no-op: those
/// call sites only run on `Int`-kinded operand types, where `int_bits` is
/// always 8/16/32/64).
fn mask128(bits: u32, v: u128) -> u128 {
    if bits == 0 || bits >= 128 {
        v
    } else {
        v & ((1u128 << bits) - 1)
    }
}

fn sign_extend(bits: u32, v: u128) -> i128 {
    if bits == 0 || bits >= 128 {
        v as i128
    } else {
        let shift = 128 - bits;
        ((v << shift) as i128) >> shift
    }
}

fn const_int(f: &AirFunction, v: ValueId) -> Option<u64> {
    match f.insts[v.0 as usize].kind {
        InstKind::ConstInt(x) => Some(x),
        _ => None,
    }
}

fn const_float(f: &AirFunction, v: ValueId) -> Option<f64> {
    match f.insts[v.0 as usize].kind {
        InstKind::ConstFloat(bits) => Some(f64::from_bits(bits)),
        _ => None,
    }
}

fn const_bool(f: &AirFunction, v: ValueId) -> Option<bool> {
    match f.insts[v.0 as usize].kind {
        InstKind::ConstBool(b) => Some(b),
        _ => None,
    }
}

/// Folds every instruction in `f` whose operands are already `Const*` into a
/// single `Const*`, in increasing `ValueId` order. `AIR` is built in strict
/// def-before-use order (`FnLowering::emit` pushes to `f.insts` as values are
/// created), so by the time instruction `i` is visited, any operand it reads
/// has already been folded if it could be.
fn fold_constants(f: &mut AirFunction, types: &TypeInterner) -> bool {
    let mut changed = false;
    for i in 0..f.insts.len() {
        if let Some(folded) = fold_one(f, i, types) {
            f.insts[i].kind = folded;
            changed = true;
        }
    }
    changed
}

fn fold_one(f: &AirFunction, i: usize, types: &TypeInterner) -> Option<InstKind> {
    let ty = f.insts[i].ty;
    match f.insts[i].kind.clone() {
        InstKind::Neg(v) => {
            let bits = int_bits(types.kind(ty));
            let a = mask128(bits, const_int(f, v)? as u128);
            Some(InstKind::ConstInt(mask128(bits, 0u128.wrapping_sub(a)) as u64))
        }
        InstKind::Not(v) => {
            if let Some(b) = const_bool(f, v) {
                Some(InstKind::ConstBool(!b))
            } else {
                let bits = int_bits(types.kind(ty));
                let a = mask128(bits, const_int(f, v)? as u128);
                Some(InstKind::ConstInt(mask128(bits, !a) as u64))
            }
        }
        InstKind::Add(a, b, OverflowMode::Wrap) => {
            let bits = int_bits(types.kind(ty));
            let (a, b) = (mask128(bits, const_int(f, a)? as u128), mask128(bits, const_int(f, b)? as u128));
            Some(InstKind::ConstInt(mask128(bits, a.wrapping_add(b)) as u64))
        }
        InstKind::Sub(a, b, OverflowMode::Wrap) => {
            let bits = int_bits(types.kind(ty));
            let (a, b) = (mask128(bits, const_int(f, a)? as u128), mask128(bits, const_int(f, b)? as u128));
            Some(InstKind::ConstInt(mask128(bits, a.wrapping_sub(b)) as u64))
        }
        InstKind::Mul(a, b, OverflowMode::Wrap) => {
            let bits = int_bits(types.kind(ty));
            let (a, b) = (mask128(bits, const_int(f, a)? as u128), mask128(bits, const_int(f, b)? as u128));
            Some(InstKind::ConstInt(mask128(bits, a.wrapping_mul(b)) as u64))
        }
        InstKind::BitAnd(a, b) => Some(InstKind::ConstInt(const_int(f, a)? & const_int(f, b)?)),
        InstKind::BitOr(a, b) => Some(InstKind::ConstInt(const_int(f, a)? | const_int(f, b)?)),
        InstKind::BitXor(a, b) => Some(InstKind::ConstInt(const_int(f, a)? ^ const_int(f, b)?)),
        InstKind::Shl(a, b, OverflowMode::Wrap) => {
            let bits = int_bits(types.kind(ty));
            if bits == 0 {
                return None;
            }
            let a = mask128(bits, const_int(f, a)? as u128);
            let sh = (const_int(f, b)? as u32) & (bits - 1);
            Some(InstKind::ConstInt(mask128(bits, a.wrapping_shl(sh)) as u64))
        }
        InstKind::LShr(a, b, OverflowMode::Wrap) => {
            let bits = int_bits(types.kind(ty));
            if bits == 0 {
                return None;
            }
            let a = mask128(bits, const_int(f, a)? as u128);
            let sh = (const_int(f, b)? as u32) & (bits - 1);
            Some(InstKind::ConstInt(mask128(bits, a >> sh) as u64))
        }
        InstKind::AShr(a, b, OverflowMode::Wrap) => {
            let bits = int_bits(types.kind(ty));
            if bits == 0 {
                return None;
            }
            let a = sign_extend(bits, const_int(f, a)? as u128);
            let sh = (const_int(f, b)? as u32) & (bits - 1);
            Some(InstKind::ConstInt(mask128(bits, (a >> sh) as u128) as u64))
        }
        InstKind::FNeg(v) => Some(InstKind::ConstFloat((-const_float(f, v)?).to_bits())),
        InstKind::FAdd(a, b) => Some(InstKind::ConstFloat((const_float(f, a)? + const_float(f, b)?).to_bits())),
        InstKind::FSub(a, b) => Some(InstKind::ConstFloat((const_float(f, a)? - const_float(f, b)?).to_bits())),
        InstKind::FMul(a, b) => Some(InstKind::ConstFloat((const_float(f, a)? * const_float(f, b)?).to_bits())),
        InstKind::FDiv(a, b) => Some(InstKind::ConstFloat((const_float(f, a)? / const_float(f, b)?).to_bits())),
        InstKind::ICmp(op, a, b) => {
            let bits = int_bits(types.kind(f.insts[a.0 as usize].ty));
            let (ra, rb) = (const_int(f, a)?, const_int(f, b)?);
            let res = match op {
                IntCmp::Eq => mask128(bits, ra as u128) == mask128(bits, rb as u128),
                IntCmp::Ne => mask128(bits, ra as u128) != mask128(bits, rb as u128),
                IntCmp::SLt => sign_extend(bits, ra as u128) < sign_extend(bits, rb as u128),
                IntCmp::SLe => sign_extend(bits, ra as u128) <= sign_extend(bits, rb as u128),
                IntCmp::SGt => sign_extend(bits, ra as u128) > sign_extend(bits, rb as u128),
                IntCmp::SGe => sign_extend(bits, ra as u128) >= sign_extend(bits, rb as u128),
                IntCmp::ULt => mask128(bits, ra as u128) < mask128(bits, rb as u128),
                IntCmp::ULe => mask128(bits, ra as u128) <= mask128(bits, rb as u128),
                IntCmp::UGt => mask128(bits, ra as u128) > mask128(bits, rb as u128),
                IntCmp::UGe => mask128(bits, ra as u128) >= mask128(bits, rb as u128),
            };
            Some(InstKind::ConstBool(res))
        }
        InstKind::FCmp(op, a, b) => {
            let (fa, fb) = (const_float(f, a)?, const_float(f, b)?);
            let res = match op {
                FloatCmp::Eq => fa == fb,
                FloatCmp::Ne => fa != fb,
                FloatCmp::Lt => fa < fb,
                FloatCmp::Le => fa <= fb,
                FloatCmp::Gt => fa > fb,
                FloatCmp::Ge => fa >= fb,
            };
            Some(InstKind::ConstBool(res))
        }
        // Integer-width casts: exact, no trap/saturation involved, so always
        // safe to fold. Needed in particular so a folded bounds-check index
        // (`idx` widened to `u64` via `SExt`/`ZExt` before the `idx >= len`
        // `ICmp`, see `LoadElem`/`LoadLocalElem` lowering) actually reaches
        // `ICmp` as a `ConstInt` — without this, `simplify_branches` never
        // sees a foldable bounds check even for a literal constant index.
        // `IntToFloat`/`FloatToInt`/`FloatCast` are deliberately not folded
        // here: `FloatToInt` is saturating (`llvm.fptosi.sat`/`fptoui.sat`)
        // and reproducing that exactly is deferred rather than risking a
        // subtly wrong edge case (NaN, out-of-range) — same policy as
        // `SDiv`/`UDiv`/`SRem`/`URem`.
        InstKind::Trunc(v) => {
            let result_bits = int_bits(types.kind(ty));
            let a = const_int(f, v)?;
            Some(InstKind::ConstInt(mask128(result_bits, a as u128) as u64))
        }
        InstKind::ZExt(v) => {
            let src_bits = int_bits(types.kind(f.insts[v.0 as usize].ty));
            let a = mask128(src_bits, const_int(f, v)? as u128);
            Some(InstKind::ConstInt(a as u64))
        }
        InstKind::SExt(v) => {
            let src_bits = int_bits(types.kind(f.insts[v.0 as usize].ty));
            let result_bits = int_bits(types.kind(ty));
            let a = sign_extend(src_bits, const_int(f, v)? as u128);
            Some(InstKind::ConstInt(mask128(result_bits, a as u128) as u64))
        }
        _ => None,
    }
}

/// `cse_fn`-eligible is strictly narrower than `is_pure`: on top of excluding
/// every impure instruction, it also excludes every *load* — `LoadLocal`,
/// `LoadElem`, `LoadLocalElem`, `SliceLoad`, `SliceFromLocal`,
/// `SliceFromPtrLen` — and `StoreLocal` itself (merging two stores, even
/// identical ones, is never valid: the later one must still happen). See the
/// module doc comment for the alias-analysis reason loads are excluded.
fn is_cse_eligible(kind: &InstKind) -> bool {
    is_pure(kind)
        && !matches!(
            kind,
            InstKind::StoreLocal(..)
                | InstKind::LoadLocal(_)
                | InstKind::LoadElem { .. }
                | InstKind::LoadLocalElem { .. }
                | InstKind::SliceLoad { .. }
                | InstKind::SliceFromLocal { .. }
                | InstKind::SliceFromPtrLen { .. }
        )
}

/// Local (single-basic-block) common subexpression elimination. Needs no
/// dominance analysis because it never looks outside the block it is
/// currently scanning: within one block, instructions execute in the listed
/// order on every path that reaches the block at all, so "defined earlier in
/// this block" always means "available at this point".
fn cse_fn(f: &mut AirFunction) -> bool {
    if f.insts.is_empty() {
        return false;
    }
    let n_insts = f.insts.len();
    let mut subst: Vec<Option<ValueId>> = vec![None; n_insts];

    for b in &f.blocks {
        let mut seen: HashMap<(InstKind, TypeId), ValueId> = HashMap::new();
        for &vid in &b.insts {
            let i = vid.0 as usize;
            if !is_cse_eligible(&f.insts[i].kind) {
                continue;
            }
            // Normalize this instruction's operands through the substitutions
            // found so far in this block, so a duplicate-of-a-duplicate
            // (`v2` CSE'd to `v1`, then `v3`/`v4` both built from `v2`) is
            // still recognized as the same key.
            let mut key_kind = f.insts[i].kind.clone();
            rewrite_inst_operands(&mut key_kind, &subst);
            let key = (key_kind, f.insts[i].ty);
            if let Some(&earlier) = seen.get(&key) {
                subst[i] = Some(earlier);
            } else {
                seen.insert(key, vid);
            }
        }
    }

    if subst.iter().all(|s| s.is_none()) {
        return false;
    }
    for inst in &mut f.insts {
        rewrite_inst_operands(&mut inst.kind, &subst);
    }
    for b in &mut f.blocks {
        match &mut b.term {
            Terminator::Branch { cond, .. } => *cond = resolve(&subst, *cond),
            Terminator::Return(Some(v)) => *v = resolve(&subst, *v),
            _ => {}
        }
    }
    for b in &mut f.blocks {
        b.insts.retain(|&vid| subst[vid.0 as usize].is_none());
    }
    true
}

/// Removes every pure instruction (`is_pure`) with zero remaining uses, and
/// every `StoreLocal` to a local that is never `LoadLocal`-read and never
/// address-taken anywhere in the function. Iterates internally: removing a
/// dead `StoreLocal` can make the value it stored dead too (if that value had
/// no other use), and so on transitively, so this loops to a per-function
/// fixpoint rather than relying on `optimize_module`'s outer round loop (a
/// single inner fixpoint is cheaper than re-running fold/propagate/CSE just
/// to reach the same result).
fn dce_fn(f: &mut AirFunction) -> bool {
    let n_locals = f.locals.len();
    let n_insts = f.insts.len();
    if n_insts == 0 {
        return false;
    }

    // Per-`ValueId` use sites, needed only for the escape trace below (which
    // `LocalAddr`s can be proven write-only and non-escaping). Walks each
    // block's own `insts` list, not raw `f.insts` directly — an earlier pass
    // in this same `cleanup_to_fixpoint` round (e.g. `simplify_fn` dropping a
    // propagated-away `StoreLocal`) can leave a now-dead instruction behind
    // in `f.insts` without deleting it (renumbering every later `ValueId`
    // isn't worth it); scanning `f.insts` directly would see that orphan's
    // stale operand references as if they were still live uses.
    let mut users: Vec<Vec<usize>> = vec![Vec::new(); n_insts];
    for b in &f.blocks {
        for &vid in &b.insts {
            let i = vid.0 as usize;
            for_each_value_operand(&f.insts[i].kind, |v| users[v.0 as usize].push(i));
        }
    }
    let mut escapes_via_term = vec![false; n_insts];
    for b in &f.blocks {
        if let Terminator::Return(Some(v)) = b.term {
            escapes_via_term[v.0 as usize] = true;
        }
    }

    let mut loaded = vec![false; n_locals];
    let mut addr_taken = vec![false; n_locals];
    let mut dead = vec![false; n_insts];
    for (i, inst) in f.insts.iter().enumerate() {
        match &inst.kind {
            InstKind::LoadLocal(lid) => loaded[lid.0 as usize] = true,
            InstKind::LocalAddr(lid) => {
                let root = ValueId(i as u32);
                match trace_nonescaping_write_only(f, &users, &escapes_via_term, root) {
                    Some(chain) => {
                        for idx in chain {
                            dead[idx] = true;
                        }
                    }
                    None => addr_taken[lid.0 as usize] = true,
                }
            }
            InstKind::StoreField(lid, _, _)
            | InstKind::StoreElem { local: lid, .. }
            | InstKind::LoadLocalElem { local: lid, .. }
            | InstKind::SliceFromLocal { local: lid, .. }
            | InstKind::SliceStore { slice_local: lid, .. } => addr_taken[lid.0 as usize] = true,
            _ => {}
        }
    }
    for l in &f.locals {
        if l.is_inout_ptr {
            // Backs an `inout` parameter: the caller observes it, so treat
            // it as always live even if this function body never reads it.
            addr_taken[l.id.0 as usize] = true;
        }
    }
    let local_is_dead = |lid: crate::LocalId| !loaded[lid.0 as usize] && !addr_taken[lid.0 as usize];

    // `removable[i]`: true for anything eligible to disappear once its use
    // count hits zero (pure instructions, plus `StoreLocal` to a dead local).
    // Never recomputed inside the fixpoint loop below — only which of these
    // candidates currently has zero uses changes round to round.
    let mut removable = vec![false; n_insts];
    for (i, inst) in f.insts.iter().enumerate() {
        removable[i] = match &inst.kind {
            InstKind::StoreLocal(lid, _) => local_is_dead(*lid),
            k => is_pure(k),
        };
    }

    loop {
        let mut uses = vec![0u32; n_insts];
        for (i, inst) in f.insts.iter().enumerate() {
            if dead[i] {
                continue;
            }
            count_inst_uses(&inst.kind, &mut uses);
        }
        for b in &f.blocks {
            match b.term {
                Terminator::Branch { cond, .. } => uses[cond.0 as usize] += 1,
                Terminator::Return(Some(v)) => uses[v.0 as usize] += 1,
                _ => {}
            }
        }
        let mut changed_this_round = false;
        for i in 0..n_insts {
            if !dead[i] && removable[i] && uses[i] == 0 {
                dead[i] = true;
                changed_this_round = true;
            }
        }
        if !changed_this_round {
            break;
        }
    }

    if !dead.iter().any(|&d| d) {
        return false;
    }
    for b in &mut f.blocks {
        b.insts.retain(|&vid| !dead[vid.0 as usize]);
    }
    true
}

/// A sound, narrowly-scoped escape analysis used by `dce_fn` to go beyond
/// its default "any `LocalAddr` means always live" fallback: attempts to
/// prove that the pointer produced by `root` (a `LocalAddr`) never escapes
/// this function — never a `Call` argument, a `Return` value, the *value*
/// operand of a `StorePtr` (i.e. the pointer itself being written out
/// somewhere), or a `PtrToInt` operand — and is never read back (no
/// `LoadPtr` anywhere derives from it), following the pointer through
/// `FieldAddr`/`PtrAdd` derivation chains (a sub-address derived from a
/// non-escaping base is non-escaping too, provided *its* own uses are also
/// innocuous). Any other use (in particular `LoadPtr`, a `Call` argument,
/// or a `StorePtr` value operand) fails the proof and returns `None` —
/// fail-closed, same as every other pass in this module: an unrecognized
/// use means "don't touch it", not "assume it's safe".
///
/// On success, every write through this never-read, never-escaping
/// pointer is unobserved by construction (the backing stack slot is about
/// to disappear with nothing left to read it), so the whole chain — the
/// `LocalAddr` itself, every `FieldAddr`/`PtrAdd` derived from it, and
/// every `StorePtr` that writes through it — is dead code, returned as the
/// list of instruction indices `dce_fn` marks dead immediately (this does
/// *not* promote a value out to a register the way real SROA would; it
/// only proves these specific writes are unobservable and removes them).
fn trace_nonescaping_write_only(f: &AirFunction, users: &[Vec<usize>], escapes_via_term: &[bool], root: ValueId) -> Option<Vec<usize>> {
    let mut chain = vec![root.0 as usize];
    let mut frontier = vec![root];
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    seen.insert(root.0);
    while let Some(v) = frontier.pop() {
        if escapes_via_term[v.0 as usize] {
            return None;
        }
        for &user_idx in &users[v.0 as usize] {
            match f.insts[user_idx].kind {
                InstKind::StorePtr(addr, val) => {
                    if val == v {
                        return None; // the pointer itself is being stored as data: can be read back via another path
                    }
                    if addr != v {
                        return None; // unreachable in practice (v must be an operand to appear in `users[v]`), but fail closed
                    }
                    chain.push(user_idx);
                }
                InstKind::FieldAddr(base, _, _) if base == v => {
                    let derived = ValueId(user_idx as u32);
                    if seen.insert(derived.0) {
                        chain.push(user_idx);
                        frontier.push(derived);
                    }
                }
                InstKind::PtrAdd(base, _, _) if base == v => {
                    let derived = ValueId(user_idx as u32);
                    if seen.insert(derived.0) {
                        chain.push(user_idx);
                        frontier.push(derived);
                    }
                }
                // `LoadPtr` (a real read), a `Call` argument, `PtrToInt`, or
                // any other use: can't prove this pointer is write-only and
                // non-escaping.
                _ => return None,
            }
        }
    }
    Some(chain)
}

fn block_successors(term: &Terminator) -> [Option<BlockId>; 2] {
    match *term {
        Terminator::Jump(t) => [Some(t), None],
        Terminator::Branch { then_bb, else_bb, .. } => [Some(then_bb), Some(else_bb)],
        Terminator::Return(_) | Terminator::Trap | Terminator::Unreachable => [None, None],
    }
}

/// Folds a `Branch` whose condition is already a compile-time `ConstBool`
/// into an unconditional `Jump`, then prunes every block no longer
/// reachable from `bb0`.
///
/// This is what turns a folded bounds check into an actual elimination: the
/// `idx >= len` guard's result is `fold_constants`'s job, not this pass's —
/// it already reduces that `ICmp` to a `ConstBool` whenever both the index
/// and the length (always statically known, see `LoadElem`/`StoreElem`/
/// `LoadLocalElem`'s `len: u64` field) are compile-time constants. A folded
/// `ConstBool` that nothing but a branch condition reads is otherwise inert;
/// this pass is what acts on it: the branch collapses to a direct jump to
/// whichever side is actually reachable, and the trap block it used to
/// guard becomes unreachable and is pruned.
/// General bounds-check elimination for a *non-constant* index provably
/// within range (e.g. a loop induction variable bounded by the array's own
/// length) needs value-range analysis this module doesn't do; that stays
/// `PROPOSED`.
///
/// A pruned block is not removed from `f.blocks` (that would renumber every
/// other block's `BlockId`); it is emptied and its terminator set to
/// `Unreachable` instead, which `verify_function` and `LLVMVerifyModule`
/// both accept (a block with no predecessors containing only `unreachable`
/// is valid IR).
fn simplify_branches(f: &mut AirFunction) -> bool {
    if f.blocks.is_empty() {
        return false;
    }
    let mut changed = false;
    for b in &mut f.blocks {
        if let Terminator::Branch { cond, then_bb, else_bb } = b.term {
            if let InstKind::ConstBool(val) = f.insts[cond.0 as usize].kind {
                b.term = Terminator::Jump(if val { then_bb } else { else_bb });
                changed = true;
            }
        }
    }

    let n = f.blocks.len();
    let mut reachable = vec![false; n];
    let mut stack = vec![0usize];
    reachable[0] = true;
    while let Some(bi) = stack.pop() {
        for succ in block_successors(&f.blocks[bi].term).into_iter().flatten() {
            let si = succ.0 as usize;
            if !reachable[si] {
                reachable[si] = true;
                stack.push(si);
            }
        }
    }
    for (bi, b) in f.blocks.iter_mut().enumerate() {
        if reachable[bi] {
            continue;
        }
        if !b.insts.is_empty() || !matches!(b.term, Terminator::Unreachable) {
            b.insts.clear();
            b.term = Terminator::Unreachable;
            changed = true;
        }
    }
    changed
}

/// Loop-invariant code motion: hoists a pure, alias-free (same gate as CSE,
/// `is_cse_eligible` — excludes every load, since this module has no alias
/// analysis) instruction out of a natural loop into its unique preheader,
/// whenever every one of its operands is defined outside the loop (or is
/// itself already hoisted this pass, so a chain of invariant instructions
/// hoists together in one linear scan).
///
/// Loops are found via real dominance (Cooper–Harvey–Kennedy iterative
/// dominators over a reverse-postorder numbering), not a block-id-range
/// heuristic: a loop body's own control flow (nested `if`/`while`) can
/// allocate blocks with ids *larger* than the loop's `exit` block, which is
/// itself allocated before the body is lowered — so "contiguous id range"
/// does not reliably describe a loop's blocks in this compiler's lowering.
///
/// Hoisting is only performed when the loop header has exactly one
/// predecessor outside the loop body (a single preheader): more than one
/// means a shape this pass does not reason about (left alone, not hoisted);
/// zero cannot happen for a block with a back edge into it. Each distinct
/// header is only ever processed once per call (nested loops have distinct
/// headers, so this does not limit nesting) — this is not iterated to its
/// own fixpoint across multiple loops; `optimize_module` re-running the
/// fold/propagate/CSE/DCE cleanup after `licm_fn` is what lets a hoisted
/// value feed further simplification.
///
/// Why hoisting a *pure* (no side effects, no possible trap — `is_pure`
/// already excludes `SDiv`/`UDiv`/`SRem`/`URem` for exactly this reason) and
/// alias-free instruction is sound even when its original occurrence is
/// behind a nested conditional inside the loop body, with no separate
/// "control-equivalent to the header" proof needed: since `AIR` has no phi
/// nodes, a value can only be *used* in a block its defining instruction's
/// block dominates (ordinary SSA dominance), and the preheader dominates
/// every block in the loop (it is the loop's only entry edge) — so moving
/// the computation earlier is always valid for any of its uses, and
/// computing it unconditionally (even on an iteration, or an entry, that
/// would originally have skipped it) cannot be observed, because it cannot
/// trap and has no side effect to observe.
fn licm_fn(f: &mut AirFunction) -> bool {
    let n = f.blocks.len();
    if n < 2 {
        return false;
    }
    let preds = compute_preds(f);
    let rpo = compute_rpo(f);
    if rpo.len() < 2 {
        return false;
    }
    let idom = compute_idom(&preds, &rpo);

    let mut def_block = vec![usize::MAX; f.insts.len()];
    for (bi, b) in f.blocks.iter().enumerate() {
        for &vid in &b.insts {
            def_block[vid.0 as usize] = bi;
        }
    }

    let mut changed = false;
    let mut headers_done: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for latch in 0..n {
        for succ in block_successors(&f.blocks[latch].term).into_iter().flatten() {
            let header = succ.0 as usize;
            if idom[latch].is_none() || !dominates(header, latch, &idom) {
                continue; // not a back edge (or latch itself unreachable)
            }
            if !headers_done.insert(header) {
                continue;
            }

            let body: std::collections::HashSet<usize> = natural_loop_body(header, latch, &preds);
            let preheaders: Vec<usize> = preds[header].iter().copied().filter(|p| !body.contains(p)).collect();
            let [pre] = preheaders.as_slice() else {
                continue; // zero or multiple external entries: not a shape this pass hoists out of
            };
            let pre = *pre;

            let mut body_sorted: Vec<usize> = body.iter().copied().collect();
            body_sorted.sort_unstable();

            let mut hoisted: std::collections::HashSet<ValueId> = std::collections::HashSet::new();
            let mut hoist_order: Vec<ValueId> = Vec::new();
            for &bi in &body_sorted {
                for &vid in &f.blocks[bi].insts {
                    let kind = &f.insts[vid.0 as usize].kind;
                    if !is_cse_eligible(kind) {
                        continue;
                    }
                    let mut invariant = true;
                    for_each_value_operand(kind, |opv| {
                        if def_block[opv.0 as usize] != usize::MAX
                            && body.contains(&def_block[opv.0 as usize])
                            && !hoisted.contains(&opv)
                        {
                            invariant = false;
                        }
                    });
                    if invariant {
                        hoisted.insert(vid);
                        hoist_order.push(vid);
                    }
                }
            }
            if hoist_order.is_empty() {
                continue;
            }
            for &bi in &body_sorted {
                f.blocks[bi].insts.retain(|v| !hoisted.contains(v));
            }
            f.blocks[pre].insts.extend(hoist_order);
            changed = true;
        }
    }
    changed
}

fn compute_preds(f: &AirFunction) -> Vec<Vec<usize>> {
    let n = f.blocks.len();
    let mut preds = vec![Vec::new(); n];
    for (bi, b) in f.blocks.iter().enumerate() {
        for succ in block_successors(&b.term).into_iter().flatten() {
            preds[succ.0 as usize].push(bi);
        }
    }
    preds
}

/// Reverse postorder over blocks reachable from `bb0`, via an explicit-stack
/// (non-recursive) postorder DFS.
fn compute_rpo(f: &AirFunction) -> Vec<usize> {
    let n = f.blocks.len();
    let mut visited = vec![false; n];
    let mut postorder = Vec::with_capacity(n);
    let mut stack: Vec<(usize, u8)> = vec![(0, 0)];
    visited[0] = true;
    while let Some(&mut (node, ref mut next)) = stack.last_mut() {
        let succs = block_successors(&f.blocks[node].term);
        if (*next as usize) < succs.len() {
            let s = succs[*next as usize];
            *next += 1;
            if let Some(s) = s {
                let si = s.0 as usize;
                if !visited[si] {
                    visited[si] = true;
                    stack.push((si, 0));
                }
            }
        } else {
            postorder.push(node);
            stack.pop();
        }
    }
    postorder.reverse();
    postorder
}

/// Cooper–Harvey–Kennedy iterative dominator computation. `idom[b] == None`
/// means `b` is unreachable from `bb0` (excluded from `rpo`).
fn compute_idom(preds: &[Vec<usize>], rpo: &[usize]) -> Vec<Option<usize>> {
    let n = preds.len();
    let mut rpo_index = vec![usize::MAX; n];
    for (i, &b) in rpo.iter().enumerate() {
        rpo_index[b] = i;
    }
    let mut idom = vec![None; n];
    idom[rpo[0]] = Some(rpo[0]);
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &rpo[1..] {
            let mut new_idom: Option<usize> = None;
            for &p in &preds[b] {
                if idom[p].is_none() {
                    continue;
                }
                new_idom = Some(match new_idom {
                    None => p,
                    Some(cur) => intersect(cur, p, &idom, &rpo_index),
                });
            }
            if idom[b] != new_idom {
                idom[b] = new_idom;
                changed = true;
            }
        }
    }
    idom
}

fn intersect(mut a: usize, mut b: usize, idom: &[Option<usize>], rpo_index: &[usize]) -> usize {
    while a != b {
        while rpo_index[a] > rpo_index[b] {
            a = idom[a].unwrap();
        }
        while rpo_index[b] > rpo_index[a] {
            b = idom[b].unwrap();
        }
    }
    a
}

/// Whether `h` dominates `b` (`h == b` counts), by walking `b`'s `idom` chain.
fn dominates(h: usize, mut b: usize, idom: &[Option<usize>]) -> bool {
    loop {
        if b == h {
            return true;
        }
        match idom[b] {
            Some(p) if p != b => b = p,
            _ => return false,
        }
    }
}

/// The natural loop for back edge `latch -> header`: `header` itself, plus
/// every block that can reach `latch` by walking predecessors without
/// already having crossed `header`.
fn natural_loop_body(header: usize, latch: usize, preds: &[Vec<usize>]) -> std::collections::HashSet<usize> {
    let mut body = std::collections::HashSet::new();
    body.insert(header);
    if latch != header {
        body.insert(latch);
        let mut stack = vec![latch];
        while let Some(n) = stack.pop() {
            for &p in &preds[n] {
                if body.insert(p) {
                    stack.push(p);
                }
            }
        }
    }
    body
}

/// Calls `visit` once for every `ValueId` operand *read* by `kind` (not
/// `LocalId`s — `licm_fn`'s candidate gate, `is_cse_eligible`, already
/// excludes every instruction that reads through a `LocalId`-addressed
/// local, so no caller needs those). Exhaustive over `InstKind` so the
/// compiler catches a missed variant if one is ever added.
fn for_each_value_operand(kind: &InstKind, mut visit: impl FnMut(ValueId)) {
    match kind {
        InstKind::ConstInt(_)
        | InstKind::ConstFloat(_)
        | InstKind::ConstBool(_)
        | InstKind::ConstUnit
        | InstKind::ConstBytes(_)
        | InstKind::FnAddr(_)
        | InstKind::Param(_)
        | InstKind::LoadLocal(_)
        | InstKind::LocalAddr(_)
        | InstKind::SliceFromLocal { .. } => {}
        InstKind::StoreLocal(_, v) => visit(*v),
        InstKind::StoreField(_, _, v) => visit(*v),
        InstKind::StoreElem { index, value, .. } => {
            visit(*index);
            visit(*value);
        }
        InstKind::FieldAddr(v, _, _) => visit(*v),
        InstKind::LoadPtr(v, _) => visit(*v),
        InstKind::StorePtr(a, b) => {
            visit(*a);
            visit(*b);
        }
        InstKind::PtrAdd(a, _, b) => {
            visit(*a);
            visit(*b);
        }
        InstKind::PtrToInt(v) | InstKind::IntToPtr(v) => visit(*v),
        InstKind::MakeStruct(_, vals) | InstKind::MakeArray(_, vals) => {
            for v in vals {
                visit(*v);
            }
        }
        InstKind::ExtractField(v, _, _) => visit(*v),
        InstKind::LoadElem { base, index, .. } => {
            visit(*base);
            visit(*index);
        }
        InstKind::LoadLocalElem { index, .. } => visit(*index),
        InstKind::SliceFromPtrLen { ptr, len } => {
            visit(*ptr);
            visit(*len);
        }
        InstKind::SliceLen(v) | InstKind::SlicePtr(v) => visit(*v),
        InstKind::SliceLoad { slice, index, .. } => {
            visit(*slice);
            visit(*index);
        }
        InstKind::SliceStore { index, value, .. } => {
            visit(*index);
            visit(*value);
        }
        InstKind::MakeEnum { fields, .. } => {
            for v in fields {
                visit(*v);
            }
        }
        InstKind::ExtractEnumTag { val, .. } => visit(*val),
        InstKind::ExtractEnumField { val, .. } => visit(*val),
        InstKind::EnumTagAtPtr { ptr, .. } => visit(*ptr),
        InstKind::EnumFieldAddr { ptr, .. } => visit(*ptr),
        InstKind::Print { args, .. } => {
            for v in args {
                visit(*v);
            }
        }
        InstKind::Add(a, b, _)
        | InstKind::Sub(a, b, _)
        | InstKind::Mul(a, b, _)
        | InstKind::SDiv(a, b)
        | InstKind::UDiv(a, b)
        | InstKind::SRem(a, b)
        | InstKind::URem(a, b)
        | InstKind::BitAnd(a, b)
        | InstKind::BitOr(a, b)
        | InstKind::BitXor(a, b)
        | InstKind::Shl(a, b, _)
        | InstKind::LShr(a, b, _)
        | InstKind::AShr(a, b, _)
        | InstKind::FAdd(a, b)
        | InstKind::FSub(a, b)
        | InstKind::FMul(a, b)
        | InstKind::FDiv(a, b)
        | InstKind::ICmp(_, a, b)
        | InstKind::FCmp(_, a, b) => {
            visit(*a);
            visit(*b);
        }
        InstKind::Neg(v)
        | InstKind::Not(v)
        | InstKind::FNeg(v)
        | InstKind::Trunc(v)
        | InstKind::ZExt(v)
        | InstKind::SExt(v)
        | InstKind::IntToFloat(v, _)
        | InstKind::FloatToInt(v, _)
        | InstKind::FloatCast(v) => visit(*v),
        InstKind::Call(_, vals) => {
            for v in vals {
                visit(*v);
            }
        }
    }
}

/// Ceiling on how many copies a loop body may be unrolled into.
const UNROLL_MAX_TRIP_COUNT: u64 = 8;
/// Ceiling on total instructions added by one unroll (`trip_count * body
/// size`), so a deeply-nested call site can't blow up compile time/size.
const UNROLL_MAX_TOTAL_INSTS: usize = 256;

/// Full loop unrolling for a loop whose exact trip count is provable at
/// compile time, scoped deliberately narrowly for a first sound
/// implementation — every bail-out below is a real, checked precondition,
/// not a guess:
/// - the loop body (every block between the header's condition check and
///   the back edge) must be a straight-line chain of `Jump`-only blocks
///   with **no internal branch** (`linear_chain`) — this covers both
///   `while`'s single body block and `for`'s separate body/step blocks,
///   but declines anything with nested control flow in the body,
///   including — importantly — a loop that indexes an array/slice with a
///   non-constant index: that lowers to its own internal bounds-check
///   `Branch` (`LoadLocalElem`/`LoadElem`'s lowering), which this pass
///   cannot yet fold away before the loop is unrolled (the index isn't a
///   literal constant pre-unroll), so such a loop is simply left alone;
/// - the header's condition must be exactly `ICmp(SLt | ULt,
///   LoadLocal(counter), bound)` with `bound` a compile-time `ConstInt` —
///   the common `i < n` form. A `<=`/`>`/`>=` comparison, the bound on the
///   left, or a decrementing counter are left un-unrolled rather than
///   risking an off-by-one;
/// - the counter's initial value (the unique preheader's last `StoreLocal`
///   to it) must be `ConstInt`, and its per-iteration update must be
///   exactly one `counter = counter + ConstInt(step)` in the body chain
///   (not `Sub`, not more than one store, not computed any other way);
/// - the trip count `(bound - init) / step` must divide evenly, be
///   representable, and be small (`<= UNROLL_MAX_TRIP_COUNT`), and the
///   total unrolled size must stay under `UNROLL_MAX_TOTAL_INSTS`.
///
/// Mechanically, cloning is simple precisely because `AIR` locals are
/// mutable storage, not SSA values: the counter and every other
/// loop-body local keep the *same* `LocalId` across every unrolled copy
/// (a `LoadLocal` always reads whatever the most recent `StoreLocal` to
/// that `LocalId` wrote, regardless of which copy wrote it — correct
/// "current value" semantics fall out of block/instruction sequencing
/// alone). Only `ValueId`s are cloned fresh per copy, reusing
/// `remap_for_inline` with an identity `LocalId` map (no local is
/// renamed) — an operand referencing something defined *inside* the chain
/// being duplicated is remapped to this copy's fresh value; one defined
/// *outside* it (loop-invariant, shared by every copy) is left alone via
/// the identity entries pre-filled into `val_map_vec`.
fn unroll_fn(f: &mut AirFunction) -> bool {
    let n = f.blocks.len();
    if n < 2 {
        return false;
    }
    let preds = compute_preds(f);
    let rpo = compute_rpo(f);
    if rpo.len() < 2 {
        return false;
    }
    let idom = compute_idom(&preds, &rpo);

    let mut headers_done: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut loops: Vec<(usize, usize)> = Vec::new();
    for latch in 0..n {
        for succ in block_successors(&f.blocks[latch].term).into_iter().flatten() {
            let header = succ.0 as usize;
            if idom[latch].is_none() || !dominates(header, latch, &idom) {
                continue;
            }
            if !headers_done.insert(header) {
                continue;
            }
            loops.push((header, latch));
        }
    }

    let mut changed = false;
    for (header, latch) in loops {
        // Unrolling only adds new blocks and retargets the preheader's own
        // edge into `header`; it never changes any other loop's blocks or
        // predecessors, so `preds` computed once above stays valid across
        // every loop processed in this same call.
        if try_unroll_loop(f, header, latch, &preds) {
            changed = true;
        }
    }
    changed
}

/// The straight-line chain of blocks from `start` to `latch` (inclusive),
/// following `Jump`-only edges that stay within `body`. `None` if any
/// block has a non-`Jump` terminator, jumps outside `body`, or the walk
/// revisits a block (not a simple chain).
fn linear_chain(f: &AirFunction, start: usize, latch: usize, body: &std::collections::HashSet<usize>) -> Option<Vec<usize>> {
    let mut chain = Vec::new();
    let mut cur = start;
    loop {
        if chain.contains(&cur) {
            return None;
        }
        chain.push(cur);
        if cur == latch {
            return Some(chain);
        }
        match f.blocks[cur].term {
            Terminator::Jump(t) => {
                let nxt = t.0 as usize;
                if !body.contains(&nxt) {
                    return None;
                }
                cur = nxt;
            }
            _ => return None,
        }
    }
}

/// Retargets every edge in `term` that currently points to `from` to point
/// to `to` instead.
fn retarget(term: &mut Terminator, from: BlockId, to: BlockId) {
    match term {
        Terminator::Jump(t) if *t == from => *t = to,
        Terminator::Branch { then_bb, else_bb, .. } => {
            if *then_bb == from {
                *then_bb = to;
            }
            if *else_bb == from {
                *else_bb = to;
            }
        }
        _ => {}
    }
}

fn try_unroll_loop(f: &mut AirFunction, header: usize, latch: usize, preds: &[Vec<usize>]) -> bool {
    let body = natural_loop_body(header, latch, preds); // includes `header`
    let preheaders: Vec<usize> = preds[header].iter().copied().filter(|p| !body.contains(p)).collect();
    let [pre] = preheaders.as_slice() else {
        return false;
    };
    let pre = *pre;

    let (cond, then_bb, else_bb) = match f.blocks[header].term {
        Terminator::Branch { cond, then_bb, else_bb } => (cond, then_bb, else_bb),
        _ => return false,
    };
    let (op, a, b) = match f.insts[cond.0 as usize].kind {
        InstKind::ICmp(op, a, b) => (op, a, b),
        _ => return false,
    };
    if !matches!(op, IntCmp::SLt | IntCmp::ULt) {
        return false;
    }
    let counter_lid = match f.insts[a.0 as usize].kind {
        InstKind::LoadLocal(lid) => lid,
        _ => return false,
    };
    let bound = match const_int(f, b) {
        Some(v) => v,
        None => return false,
    };

    let body_only: std::collections::HashSet<usize> = body.iter().copied().filter(|&bi| bi != header).collect();
    let (body_entry, exit_bb) = match (body_only.contains(&(then_bb.0 as usize)), body_only.contains(&(else_bb.0 as usize))) {
        (true, false) => (then_bb.0 as usize, else_bb),
        (false, true) => (else_bb.0 as usize, then_bb),
        _ => return false,
    };

    let chain = match linear_chain(f, body_entry, latch, &body_only) {
        Some(c) => c,
        None => return false,
    };
    if chain.len() != body_only.len() {
        return false; // some body block isn't reachable via this one straight chain: an irregular shape
    }

    let mut init: Option<u64> = None;
    for &vid in &f.blocks[pre].insts {
        if let InstKind::StoreLocal(lid, v) = f.insts[vid.0 as usize].kind {
            if lid == counter_lid {
                init = const_int(f, v);
            }
        }
    }
    let init = match init {
        Some(v) => v,
        None => return false,
    };

    let mut step: Option<u64> = None;
    let mut step_stores = 0u32;
    for &bi in &chain {
        for &vid in &f.blocks[bi].insts {
            if let InstKind::StoreLocal(lid, v) = f.insts[vid.0 as usize].kind {
                if lid == counter_lid {
                    step_stores += 1;
                    if let InstKind::Add(x, y, _) = f.insts[v.0 as usize].kind {
                        if matches!(f.insts[x.0 as usize].kind, InstKind::LoadLocal(l) if l == counter_lid) {
                            step = const_int(f, y);
                        }
                    }
                }
            }
        }
    }
    if step_stores != 1 {
        return false;
    }
    let step = match step {
        Some(s) if s > 0 => s,
        _ => return false,
    };

    if bound < init {
        return false;
    }
    let span = bound - init;
    if span % step != 0 {
        return false;
    }
    let trip_count = span / step;
    if trip_count > UNROLL_MAX_TRIP_COUNT {
        return false;
    }
    let chain_insts: usize = chain.iter().map(|&bi| f.blocks[bi].insts.len()).sum();
    if chain_insts.saturating_mul(trip_count as usize) > UNROLL_MAX_TOTAL_INSTS {
        return false;
    }

    if trip_count == 0 {
        retarget(&mut f.blocks[pre].term, BlockId(header as u32), exit_bb);
        return true;
    }

    let chain_len = chain.len();
    let mut prev_copy_last: Option<usize> = None;
    let mut first_copy_first: Option<usize> = None;
    for _copy in 0..trip_count {
        let orig_len = f.insts.len();
        let mut val_map_vec: Vec<ValueId> = (0..orig_len as u32).map(ValueId).collect();
        let local_map_vec: Vec<LocalId> = (0..f.locals.len() as u32).map(LocalId).collect();

        let base = f.blocks.len();
        for _ in 0..chain_len {
            f.blocks.push(BlockData { insts: Vec::new(), term: Terminator::Unreachable });
        }
        let new_ids: Vec<usize> = (0..chain_len).map(|k| base + k).collect();

        for (k, &orig_bi) in chain.iter().enumerate() {
            let orig_insts = f.blocks[orig_bi].insts.clone();
            let mut new_insts = Vec::with_capacity(orig_insts.len());
            for vid in orig_insts {
                let mut kind = f.insts[vid.0 as usize].kind.clone();
                remap_for_inline(&mut kind, &val_map_vec, &local_map_vec);
                let ty = f.insts[vid.0 as usize].ty;
                let new_vid = ValueId(f.insts.len() as u32);
                f.insts.push(InstData { kind, ty });
                val_map_vec[vid.0 as usize] = new_vid;
                new_insts.push(new_vid);
            }
            f.blocks[new_ids[k]].insts = new_insts;

            f.blocks[new_ids[k]].term = match f.blocks[orig_bi].term {
                Terminator::Jump(t) => match chain.iter().position(|&x| x == t.0 as usize) {
                    Some(pos) => Terminator::Jump(BlockId(new_ids[pos] as u32)),
                    // The chain's own last block's original `Jump` target is
                    // `header` (the back edge), not another chain member;
                    // fixed up below, once this copy's own first block id is
                    // known to the *next* copy (or to `exit_bb`, for the
                    // last one).
                    None => Terminator::Unreachable,
                },
                ref other => other.clone(),
            };
        }

        if let Some(prev_last) = prev_copy_last {
            f.blocks[prev_last].term = Terminator::Jump(BlockId(new_ids[0] as u32));
        }
        first_copy_first.get_or_insert(new_ids[0]);
        prev_copy_last = Some(*new_ids.last().unwrap());
    }
    f.blocks[prev_copy_last.unwrap()].term = Terminator::Jump(exit_bb);
    retarget(&mut f.blocks[pre].term, BlockId(header as u32), BlockId(first_copy_first.unwrap() as u32));
    true
}

fn resolve(subst: &[Option<ValueId>], mut v: ValueId) -> ValueId {
    while let Some(next) = subst[v.0 as usize] {
        if next == v {
            break;
        }
        v = next;
    }
    v
}

fn simplify_fn(f: &mut AirFunction) -> bool {
    let n_locals = f.locals.len();
    let n_insts = f.insts.len();
    if n_insts == 0 {
        return false;
    }

    let mut store_count = vec![0u32; n_locals];
    let mut store_in_bb0 = vec![false; n_locals];
    let mut store_val: Vec<Option<ValueId>> = vec![None; n_locals];
    let mut addr_or_mut = vec![false; n_locals];

    for (li, l) in f.locals.iter().enumerate() {
        if l.is_inout_ptr {
            addr_or_mut[li] = true;
        }
    }

    for (bi, b) in f.blocks.iter().enumerate() {
        for &vid in &b.insts {
            match &f.insts[vid.0 as usize].kind {
                InstKind::StoreLocal(lid, v) => {
                    let i = lid.0 as usize;
                    store_count[i] += 1;
                    if bi == 0 {
                        store_in_bb0[i] = true;
                    }
                    store_val[i] = Some(*v);
                }
                InstKind::LocalAddr(lid)
                | InstKind::StoreField(lid, _, _)
                | InstKind::StoreElem { local: lid, .. }
                | InstKind::LoadLocalElem { local: lid, .. }
                | InstKind::SliceFromLocal { local: lid, .. }
                | InstKind::SliceStore { slice_local: lid, .. } => {
                    addr_or_mut[lid.0 as usize] = true;
                }
                _ => {}
            }
        }
    }

    let mut single_def: Vec<Option<ValueId>> = vec![None; n_locals];
    for i in 0..n_locals {
        if store_count[i] == 1 && store_in_bb0[i] && !addr_or_mut[i] {
            single_def[i] = store_val[i];
        }
    }

    let mut subst: Vec<Option<ValueId>> = vec![None; n_insts];
    for b in &f.blocks {
        for &vid in &b.insts {
            match &f.insts[vid.0 as usize].kind {
                InstKind::LoadLocal(lid) => {
                    if let Some(sv) = single_def[lid.0 as usize] {
                        let r = resolve(&subst, sv);
                        if r != vid {
                            subst[vid.0 as usize] = Some(r);
                        }
                    }
                }
                InstKind::ExtractField(base, _, idx) => {
                    let rb = resolve(&subst, *base);
                    if let InstKind::MakeStruct(_, ref fields) = f.insts[rb.0 as usize].kind {
                        if let Some(&fv) = fields.get(*idx) {
                            let rf = resolve(&subst, fv);
                            if rf != vid {
                                subst[vid.0 as usize] = Some(rf);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if subst.iter().all(|s| s.is_none()) {
        return false;
    }

    // Rewrite operands in all instructions & terminators.
    for inst in &mut f.insts {
        rewrite_inst_operands(&mut inst.kind, &subst);
    }
    for b in &mut f.blocks {
        match &mut b.term {
            Terminator::Branch { cond, .. } => *cond = resolve(&subst, *cond),
            Terminator::Return(Some(v)) => *v = resolve(&subst, *v),
            _ => {}
        }
    }

    // Count uses of each ValueId to drop dead MakeStruct / forwarded LoadLocal / dead StoreLocal.
    let mut uses = vec![0u32; n_insts];
    for b in &f.blocks {
        for &vid in &b.insts {
            if subst[vid.0 as usize].is_some() {
                continue;
            }
            if let InstKind::StoreLocal(lid, _) = f.insts[vid.0 as usize].kind {
                if single_def[lid.0 as usize].is_some() {
                    continue;
                }
            }
            count_inst_uses(&f.insts[vid.0 as usize].kind, &mut uses);
        }
        match b.term {
            Terminator::Branch { cond, .. } => uses[cond.0 as usize] += 1,
            Terminator::Return(Some(v)) => uses[v.0 as usize] += 1,
            _ => {}
        }
    }

    for b in &mut f.blocks {
        b.insts.retain(|&vid| {
            if subst[vid.0 as usize].is_some() {
                return false;
            }
            match &f.insts[vid.0 as usize].kind {
                InstKind::StoreLocal(lid, _) if single_def[lid.0 as usize].is_some() => false,
                InstKind::MakeStruct(_, _) if uses[vid.0 as usize] == 0 => false,
                _ => true,
            }
        });
    }
    true
}

fn rewrite_inst_operands(kind: &mut InstKind, subst: &[Option<ValueId>]) {
    match kind {
        InstKind::StoreLocal(_, v)
        | InstKind::StoreField(_, _, v)
        | InstKind::FieldAddr(v, _, _)
        | InstKind::LoadPtr(v, _)
        | InstKind::PtrToInt(v)
        | InstKind::IntToPtr(v)
        | InstKind::ExtractField(v, _, _)
        | InstKind::SliceLen(v)
        | InstKind::SlicePtr(v)
        | InstKind::ExtractEnumTag { val: v, .. }
        | InstKind::ExtractEnumField { val: v, .. }
        | InstKind::EnumTagAtPtr { ptr: v, .. }
        | InstKind::EnumFieldAddr { ptr: v, .. }
        | InstKind::Neg(v)
        | InstKind::Not(v)
        | InstKind::FNeg(v)
        | InstKind::Trunc(v)
        | InstKind::ZExt(v)
        | InstKind::SExt(v)
        | InstKind::IntToFloat(v, _)
        | InstKind::FloatToInt(v, _)
        | InstKind::FloatCast(v) => {
            *v = resolve(subst, *v);
        }
        InstKind::StoreElem { index, value, .. } | InstKind::SliceStore { index, value, .. } => {
            *index = resolve(subst, *index);
            *value = resolve(subst, *value);
        }
        InstKind::StorePtr(a, b)
        | InstKind::PtrAdd(a, _, b)
        | InstKind::LoadElem { base: a, index: b, .. }
        | InstKind::SliceFromPtrLen { ptr: a, len: b }
        | InstKind::SliceLoad { slice: a, index: b, .. }
        | InstKind::Add(a, b, _)
        | InstKind::Sub(a, b, _)
        | InstKind::Mul(a, b, _)
        | InstKind::SDiv(a, b)
        | InstKind::UDiv(a, b)
        | InstKind::SRem(a, b)
        | InstKind::URem(a, b)
        | InstKind::BitAnd(a, b)
        | InstKind::BitOr(a, b)
        | InstKind::BitXor(a, b)
        | InstKind::Shl(a, b, _)
        | InstKind::LShr(a, b, _)
        | InstKind::AShr(a, b, _)
        | InstKind::FAdd(a, b)
        | InstKind::FSub(a, b)
        | InstKind::FMul(a, b)
        | InstKind::FDiv(a, b)
        | InstKind::ICmp(_, a, b)
        | InstKind::FCmp(_, a, b) => {
            *a = resolve(subst, *a);
            *b = resolve(subst, *b);
        }
        InstKind::LoadLocalElem { index, .. } => {
            *index = resolve(subst, *index);
        }
        InstKind::MakeStruct(_, vals)
        | InstKind::MakeArray(_, vals)
        | InstKind::MakeEnum { fields: vals, .. }
        | InstKind::Print { args: vals, .. }
        | InstKind::Call(_, vals) => {
            for v in vals {
                *v = resolve(subst, *v);
            }
        }
        InstKind::ConstInt(_)
        | InstKind::ConstFloat(_)
        | InstKind::ConstBool(_)
        | InstKind::ConstUnit
        | InstKind::ConstBytes(_)
        | InstKind::FnAddr(_)
        | InstKind::Param(_)
        | InstKind::LoadLocal(_)
        | InstKind::LocalAddr(_)
        | InstKind::SliceFromLocal { .. } => {}
    }
}

fn count_inst_uses(kind: &InstKind, uses: &mut [u32]) {
    match kind {
        InstKind::StoreLocal(_, v)
        | InstKind::StoreField(_, _, v)
        | InstKind::FieldAddr(v, _, _)
        | InstKind::LoadPtr(v, _)
        | InstKind::PtrToInt(v)
        | InstKind::IntToPtr(v)
        | InstKind::ExtractField(v, _, _)
        | InstKind::SliceLen(v)
        | InstKind::SlicePtr(v)
        | InstKind::ExtractEnumTag { val: v, .. }
        | InstKind::ExtractEnumField { val: v, .. }
        | InstKind::EnumTagAtPtr { ptr: v, .. }
        | InstKind::EnumFieldAddr { ptr: v, .. }
        | InstKind::Neg(v)
        | InstKind::Not(v)
        | InstKind::FNeg(v)
        | InstKind::Trunc(v)
        | InstKind::ZExt(v)
        | InstKind::SExt(v)
        | InstKind::IntToFloat(v, _)
        | InstKind::FloatToInt(v, _)
        | InstKind::FloatCast(v) => {
            uses[v.0 as usize] += 1;
        }
        InstKind::StoreElem { index, value, .. } | InstKind::SliceStore { index, value, .. } => {
            uses[index.0 as usize] += 1;
            uses[value.0 as usize] += 1;
        }
        InstKind::StorePtr(a, b)
        | InstKind::PtrAdd(a, _, b)
        | InstKind::LoadElem { base: a, index: b, .. }
        | InstKind::SliceFromPtrLen { ptr: a, len: b }
        | InstKind::SliceLoad { slice: a, index: b, .. }
        | InstKind::Add(a, b, _)
        | InstKind::Sub(a, b, _)
        | InstKind::Mul(a, b, _)
        | InstKind::SDiv(a, b)
        | InstKind::UDiv(a, b)
        | InstKind::SRem(a, b)
        | InstKind::URem(a, b)
        | InstKind::BitAnd(a, b)
        | InstKind::BitOr(a, b)
        | InstKind::BitXor(a, b)
        | InstKind::Shl(a, b, _)
        | InstKind::LShr(a, b, _)
        | InstKind::AShr(a, b, _)
        | InstKind::FAdd(a, b)
        | InstKind::FSub(a, b)
        | InstKind::FMul(a, b)
        | InstKind::FDiv(a, b)
        | InstKind::ICmp(_, a, b)
        | InstKind::FCmp(_, a, b) => {
            uses[a.0 as usize] += 1;
            uses[b.0 as usize] += 1;
        }
        InstKind::LoadLocalElem { index, .. } => {
            uses[index.0 as usize] += 1;
        }
        InstKind::MakeStruct(_, vals)
        | InstKind::MakeArray(_, vals)
        | InstKind::MakeEnum { fields: vals, .. }
        | InstKind::Print { args: vals, .. }
        | InstKind::Call(_, vals) => {
            for v in vals {
                uses[v.0 as usize] += 1;
            }
        }
        InstKind::ConstInt(_)
        | InstKind::ConstFloat(_)
        | InstKind::ConstBool(_)
        | InstKind::ConstUnit
        | InstKind::ConstBytes(_)
        | InstKind::FnAddr(_)
        | InstKind::Param(_)
        | InstKind::LoadLocal(_)
        | InstKind::LocalAddr(_)
        | InstKind::SliceFromLocal { .. } => {}
    }
}
