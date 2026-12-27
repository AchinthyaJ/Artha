//! Semantics-preserving `AIR` SSA/aggregate simplification pass.
//!
//! Eliminates single-definition non-address-taken `alloca` roundtrips (`LoadLocal`
//! of a `bb0`-stored local) and folds `ExtractField(MakeStruct(...), idx)` so
//! LLVM receives clean SSA values instead of redundant struct allocas.

use crate::{AirFunction, AirModule, InstKind, Terminator, ValueId};

pub fn optimize_module(module: &mut AirModule) {
    for f in &mut module.fns {
        if !f.is_extern_c && !f.blocks.is_empty() {
            simplify_fn(f);
        }
    }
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

fn simplify_fn(f: &mut AirFunction) {
    let n_locals = f.locals.len();
    let n_insts = f.insts.len();
    if n_insts == 0 {
        return;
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
        return;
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
        | InstKind::Param(_)
        | InstKind::LoadLocal(_)
        | InstKind::LocalAddr(_)
        | InstKind::SliceFromLocal { .. } => {}
    }
}
