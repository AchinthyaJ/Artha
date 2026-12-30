//! `AIR` structural and type verifier (IR.md §7).

use crate::{AirFunction, AirModule, InstKind, Terminator, ValueId};
use artha_sema::TypeInterner;

#[derive(Clone, Debug)]
pub struct VerifyError {
    pub func: String,
    pub message: String,
}

pub fn verify_module(module: &AirModule, types: &TypeInterner) -> Result<(), Vec<VerifyError>> {
    let mut errors = Vec::new();
    for f in &module.fns {
        if let Err(mut e) = verify_function(f, types) {
            errors.append(&mut e);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

pub fn verify_function(f: &AirFunction, types: &TypeInterner) -> Result<(), Vec<VerifyError>> {
    let mut errs = Vec::new();
    if f.is_extern_c {
        return Ok(());
    }
    let err = |errs: &mut Vec<VerifyError>, msg: String| {
        errs.push(VerifyError {
            func: f.name.clone(),
            message: msg,
        });
    };

    if f.blocks.is_empty() {
        err(&mut errs, "function has no basic blocks".into());
        return Err(errs);
    }

    let n_blocks = f.blocks.len();
    let n_insts = f.insts.len();
    let n_locals = f.locals.len();
    let check_val = |errs: &mut Vec<VerifyError>, v: ValueId| {
        if v.0 as usize >= n_insts {
            err(errs, format!("value v{} out of bounds (len {n_insts})", v.0));
        }
    };

    for (bi, b) in f.blocks.iter().enumerate() {
        for &vid in &b.insts {
            if vid.0 as usize >= n_insts {
                err(&mut errs, format!("bb{bi} references out-of-bounds v{}", vid.0));
                continue;
            }
            let inst = &f.insts[vid.0 as usize];
            if inst.ty == TypeInterner::ERROR {
                err(&mut errs, format!("v{} has Error poison type in AIR", vid.0));
            }
            match &inst.kind {
                InstKind::LoadLocal(l) | InstKind::LocalAddr(l) => {
                    if l.0 as usize >= n_locals {
                        err(&mut errs, format!("v{} references invalid local {}", vid.0, l.0));
                    }
                }
                InstKind::StoreLocal(l, v) | InstKind::StoreField(l, _, v) => {
                    if l.0 as usize >= n_locals {
                        err(&mut errs, format!("v{} stores invalid local {}", vid.0, l.0));
                    }
                    check_val(&mut errs, *v);
                }
                InstKind::StoreElem { local, index, value, .. } => {
                    if local.0 as usize >= n_locals {
                        err(&mut errs, format!("v{} stores invalid local {}", vid.0, local.0));
                    }
                    check_val(&mut errs, *index);
                    check_val(&mut errs, *value);
                }
                InstKind::MakeStruct(_, fields) | InstKind::MakeArray(_, fields) => {
                    for &fv in fields {
                        check_val(&mut errs, fv);
                    }
                }
                InstKind::LoadElem { base, index, .. } => {
                    check_val(&mut errs, *base);
                    check_val(&mut errs, *index);
                }
                InstKind::LoadLocalElem { local, index, .. } => {
                    if local.0 as usize >= n_locals {
                        err(&mut errs, format!("v{} loads invalid local {}", vid.0, local.0));
                    }
                    check_val(&mut errs, *index);
                }
                InstKind::SliceFromLocal { local, .. } => {
                    if local.0 as usize >= n_locals {
                        err(&mut errs, format!("v{} slices invalid local {}", vid.0, local.0));
                    }
                }
                InstKind::SliceLen(s)
                | InstKind::SlicePtr(s)
                | InstKind::ExtractEnumTag { val: s, .. }
                | InstKind::ExtractEnumField { val: s, .. }
                | InstKind::EnumTagAtPtr { ptr: s, .. }
                | InstKind::EnumFieldAddr { ptr: s, .. } => {
                    check_val(&mut errs, *s);
                }
                InstKind::SliceFromPtrLen { ptr, len } => {
                    check_val(&mut errs, *ptr);
                    check_val(&mut errs, *len);
                }
                InstKind::SliceLoad { slice, index, .. } => {
                    check_val(&mut errs, *slice);
                    check_val(&mut errs, *index);
                }
                InstKind::SliceStore { slice_local, index, value, .. } => {
                    if slice_local.0 as usize >= n_locals {
                        err(&mut errs, format!("v{} stores invalid slice local {}", vid.0, slice_local.0));
                    }
                    check_val(&mut errs, *index);
                    check_val(&mut errs, *value);
                }
                InstKind::MakeEnum { fields, .. } => {
                    for &fv in fields {
                        check_val(&mut errs, fv);
                    }
                }
                InstKind::Print { args, .. } => {
                    for &a in args {
                        check_val(&mut errs, a);
                    }
                }
                InstKind::ExtractField(b, _, _) => check_val(&mut errs, *b),
                InstKind::LoadPtr(p, _) | InstKind::PtrToInt(p) | InstKind::IntToPtr(p) | InstKind::FieldAddr(p, _, _) => {
                    check_val(&mut errs, *p);
                }
                InstKind::StorePtr(p, v) => {
                    check_val(&mut errs, *p);
                    check_val(&mut errs, *v);
                }
                InstKind::PtrAdd(p, _, off) => {
                    check_val(&mut errs, *p);
                    check_val(&mut errs, *off);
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
                    check_val(&mut errs, *a);
                    check_val(&mut errs, *b);
                }
                InstKind::Neg(a)
                | InstKind::Not(a)
                | InstKind::FNeg(a)
                | InstKind::Trunc(a)
                | InstKind::ZExt(a)
                | InstKind::SExt(a)
                | InstKind::IntToFloat(a, _)
                | InstKind::FloatToInt(a, _)
                | InstKind::FloatCast(a) => check_val(&mut errs, *a),
                InstKind::Call(_, args) => {
                    for &a in args {
                        check_val(&mut errs, a);
                    }
                }
                InstKind::ConstInt(_)
                | InstKind::ConstFloat(_)
                | InstKind::ConstBool(_)
                | InstKind::ConstUnit
                | InstKind::ConstBytes(_)
                | InstKind::FnAddr(_)
                | InstKind::Param(_) => {}
            }
        }

        match b.term {
            Terminator::Jump(t) => {
                if t.0 as usize >= n_blocks {
                    err(&mut errs, format!("bb{bi} jumps to invalid bb{}", t.0));
                }
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                check_val(&mut errs, cond);
                if (cond.0 as usize) < n_insts && f.insts[cond.0 as usize].ty != TypeInterner::BOOL {
                    err(
                        &mut errs,
                        format!(
                            "bb{bi} branch cond v{} has type {}, expected bool",
                            cond.0,
                            types.display(f.insts[cond.0 as usize].ty)
                        ),
                    );
                }
                if then_bb.0 as usize >= n_blocks || else_bb.0 as usize >= n_blocks {
                    err(&mut errs, format!("bb{bi} branch target out of bounds"));
                }
            }
            Terminator::Return(v_opt) => {
                match (v_opt, f.ret == TypeInterner::UNIT) {
                    (Some(v), false) => {
                        check_val(&mut errs, v);
                        if (v.0 as usize) < n_insts {
                            let vt = f.insts[v.0 as usize].ty;
                            if vt != f.ret && !same_bit_repr(vt, f.ret, types) {
                                err(
                                    &mut errs,
                                    format!(
                                        "bb{bi} returns {}, expected {}",
                                        types.display(vt),
                                        types.display(f.ret)
                                    ),
                                );
                            }
                        }
                    }
                    (None, true) => {}
                    (None, false) => {
                        err(
                            &mut errs,
                            format!(
                                "bb{bi} has void return in function returning {}",
                                types.display(f.ret)
                            ),
                        );
                    }
                    (Some(v), true) => {
                        check_val(&mut errs, v);
                        if (v.0 as usize) < n_insts && f.insts[v.0 as usize].ty != TypeInterner::UNIT {
                            err(&mut errs, format!("bb{bi} returns value in () function"));
                        }
                    }
                }
            }
            Terminator::Trap | Terminator::Unreachable => {}
        }
    }

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs)
    }
}

/// Returns true when two distinct Artha types share the exact same scalar
/// machine representation because `AIR` lowers same-width casts (`u64 as i64`,
/// `i32 as u32`, `*const T as *mut U`) as zero-instruction no-ops.
fn same_bit_repr(a: artha_sema::TypeId, b: artha_sema::TypeId, types: &TypeInterner) -> bool {
    use artha_sema::TypeKind;
    let ab = crate::int_bits(types.kind(a));
    let bb = crate::int_bits(types.kind(b));
    if ab > 0 && ab == bb {
        return true;
    }
    if (ab == 32 && matches!(types.kind(b), TypeKind::Char))
        || (bb == 32 && matches!(types.kind(a), TypeKind::Char))
    {
        return true;
    }
    matches!(types.kind(a), TypeKind::RawPtr { .. })
        && matches!(types.kind(b), TypeKind::RawPtr { .. })
}
