#![deny(unsafe_code)]

//! LLVM 23.1.5 C API backend (ADR-004).
//!
//! All `unsafe` FFI calls are isolated in `sys.rs` and `lower_unit` below.
//! Per Correction 1: `noalias`/`readonly` attributes are emitted ONLY when
//! `AirParam.alias_proof` explicitly proves their semantic preconditions.

pub mod sys;

use artha_ir::{
    AirModule, AliasProof, CodegenBackend, CodegenError, FloatCmp, InstKind, IntCmp,
    ObjectArtifact, OptLevel, TargetSpec, Terminator, UnwindMode,
};
use artha_sema::{FuncId, ParamMode, TypeId, TypeInterner, TypeKind};
use std::collections::HashMap;
use std::ffi::CString;

pub struct LlvmBackend;

impl LlvmBackend {
    pub fn new() -> Self {
        LlvmBackend
    }

    pub fn smoke_test_elf() -> Result<Vec<u8>, CodegenError> {
        let ctx = sys::LlvmContext::new();
        let module = sys::LlvmModule::new(&ctx, "artha_smoke");
        let builder = sys::LlvmBuilder::new(&ctx);
        let tm = sys::LlvmTargetMachine::new(
            "x86_64-unknown-linux-gnu",
            "x86-64",
            "",
            sys::LLVMCodeGenLevelDefault,
            true,
        )
        .map_err(CodegenError::new)?;
        tm.apply_to_module(&module, "x86_64-unknown-linux-gnu")
            .map_err(CodegenError::new)?;

        build_smoke_fn(&ctx, &module, &builder);

        module.verify().map_err(CodegenError::new)?;
        tm.run_passes(&module, "default<O2>")
            .map_err(CodegenError::new)?;
        tm.emit_object(&module).map_err(CodegenError::new)
    }
}

impl Default for LlvmBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(unsafe_code)]
fn build_smoke_fn(ctx: &sys::LlvmContext, module: &sys::LlvmModule, builder: &sys::LlvmBuilder) {
    let fn_name = CString::new("smoke_add").unwrap();
    let bb_name = CString::new("entry").unwrap();
    let sum_name = CString::new("sum").unwrap();
    // SAFETY: `ctx`, `module`, and `builder` are live owned LLVM handles.
    unsafe {
        let i32_ty = sys::LLVMInt32TypeInContext(ctx.raw);
        let mut params = [i32_ty, i32_ty];
        let fn_ty = sys::LLVMFunctionType(i32_ty, params.as_mut_ptr(), 2, 0);
        let f = sys::LLVMAddFunction(module.raw, fn_name.as_ptr(), fn_ty);
        let entry = sys::LLVMAppendBasicBlockInContext(ctx.raw, f, bb_name.as_ptr());
        sys::LLVMPositionBuilderAtEnd(builder.raw, entry);
        let lhs = sys::LLVMGetParam(f, 0);
        let rhs = sys::LLVMGetParam(f, 1);
        let sum = sys::LLVMBuildAdd(builder.raw, lhs, rhs, sum_name.as_ptr());
        sys::LLVMBuildRet(builder.raw, sum);
    }
}

#[allow(unsafe_code)]
fn llvm_type(ctx: sys::LLVMContextRef, types: &TypeInterner, id: TypeId) -> sys::LLVMTypeRef {
    // SAFETY: `ctx` is live for the duration of lowering.
    unsafe {
        match types.kind(id) {
            TypeKind::Unit | TypeKind::Never => sys::LLVMVoidTypeInContext(ctx),
            TypeKind::Bool => sys::LLVMInt1TypeInContext(ctx),
            TypeKind::I8 | TypeKind::U8 => sys::LLVMInt8TypeInContext(ctx),
            TypeKind::I16 | TypeKind::U16 => sys::LLVMInt16TypeInContext(ctx),
            TypeKind::I32 | TypeKind::U32 | TypeKind::Char => sys::LLVMInt32TypeInContext(ctx),
            TypeKind::I64 | TypeKind::U64 | TypeKind::ISize | TypeKind::USize => {
                sys::LLVMInt64TypeInContext(ctx)
            }
            TypeKind::F32 => sys::LLVMFloatTypeInContext(ctx),
            TypeKind::F64 => sys::LLVMDoubleTypeInContext(ctx),
            TypeKind::RawPtr { .. } => sys::LLVMPointerTypeInContext(ctx, 0),
            TypeKind::Error => sys::LLVMInt32TypeInContext(ctx),
        }
    }
}

#[allow(unsafe_code)]
fn lower_module(
    ctx: &sys::LlvmContext,
    module: &sys::LlvmModule,
    builder: &sys::LlvmBuilder,
    unit: &AirModule,
    types: &TypeInterner,
) {
    let empty = CString::new("").unwrap();
    let mut fn_vals: HashMap<FuncId, (sys::LLVMValueRef, sys::LLVMTypeRef)> = HashMap::new();

    // SAFETY: All LLVM handles live across this function; CStrings valid across calls.
    unsafe {
        let ptr_ty = sys::LLVMPointerTypeInContext(ctx.raw, 0);
        let void_ty = sys::LLVMVoidTypeInContext(ctx.raw);
        let nounwind_kind = sys::LLVMGetEnumAttributeKindForName(b"nounwind".as_ptr() as *const _, 8);
        let noalias_kind = sys::LLVMGetEnumAttributeKindForName(b"noalias".as_ptr() as *const _, 7);
        let readonly_kind = sys::LLVMGetEnumAttributeKindForName(b"readonly".as_ptr() as *const _, 8);

        // Declare `@llvm.trap()` for safe runtime traps (div-by-zero, etc.)
        let trap_name = CString::new("llvm.trap").unwrap();
        let trap_ty = sys::LLVMFunctionType(void_ty, std::ptr::null_mut(), 0, 0);
        let trap_fn = sys::LLVMAddFunction(module.raw, trap_name.as_ptr(), trap_ty);

        // Declare all functions first (forward calls supported).
        for f in &unit.fns {
            let mut p_tys: Vec<sys::LLVMTypeRef> = f
                .params
                .iter()
                .map(|p| {
                    if p.mode == ParamMode::Inout {
                        ptr_ty
                    } else {
                        llvm_type(ctx.raw, types, p.ty)
                    }
                })
                .collect();
            let ret_ty = llvm_type(ctx.raw, types, f.ret);
            let fn_ty = sys::LLVMFunctionType(ret_ty, p_tys.as_mut_ptr(), p_tys.len() as u32, 0);
            let cname = CString::new(f.name.as_str()).expect("function name contains NUL");
            let fn_val = sys::LLVMAddFunction(module.raw, cname.as_ptr(), fn_ty);

            if matches!(f.unwind, UnwindMode::Abort) && nounwind_kind != 0 {
                let a = sys::LLVMCreateEnumAttribute(ctx.raw, nounwind_kind, 0);
                sys::LLVMAddAttributeAtIndex(fn_val, sys::LLVMAttributeFunctionIndex, a);
            }
            // Correction 1: emit `noalias`/`readonly` ONLY when explicitly proven!
            for (pi, p) in f.params.iter().enumerate() {
                let attr_idx = (pi + 1) as u32; // LLVM param attrs are 1-indexed
                match p.alias_proof {
                    AliasProof::None => {}
                    AliasProof::ProvenExclusive if noalias_kind != 0 => {
                        let a = sys::LLVMCreateEnumAttribute(ctx.raw, noalias_kind, 0);
                        sys::LLVMAddAttributeAtIndex(fn_val, attr_idx, a);
                    }
                    AliasProof::ProvenReadonly if readonly_kind != 0 => {
                        let a = sys::LLVMCreateEnumAttribute(ctx.raw, readonly_kind, 0);
                        sys::LLVMAddAttributeAtIndex(fn_val, attr_idx, a);
                    }
                    _ => {}
                }
            }
            fn_vals.insert(f.id, (fn_val, fn_ty));
        }

        // Define function bodies.
        let mut str_counter = 0u32;
        for f in &unit.fns {
            if f.is_extern_c {
                continue;
            }
            let (fn_val, _) = fn_vals[&f.id];

            // Pre-create all basic blocks so forward branches resolve cleanly.
            let mut bbs = Vec::with_capacity(f.blocks.len());
            for bi in 0..f.blocks.len() {
                let bname = CString::new(format!("bb{bi}")).unwrap();
                bbs.push(sys::LLVMAppendBasicBlockInContext(ctx.raw, fn_val, bname.as_ptr()));
            }

            // Allocas live in entry block so LLVM mem2reg/SROA promotes them effortlessly.
            sys::LLVMPositionBuilderAtEnd(builder.raw, bbs[0]);
            let mut local_slots = Vec::with_capacity(f.locals.len());
            for l in &f.locals {
                let slot_ty = if l.is_inout_ptr {
                    ptr_ty
                } else {
                    llvm_type(ctx.raw, types, l.ty)
                };
                let lname = CString::new(format!("l{}", l.id.0)).unwrap();
                local_slots.push(sys::LLVMBuildAlloca(builder.raw, slot_ty, lname.as_ptr()));
            }

            let mut vals: Vec<sys::LLVMValueRef> = vec![std::ptr::null_mut(); f.insts.len()];

            for (bi, b) in f.blocks.iter().enumerate() {
                sys::LLVMPositionBuilderAtEnd(builder.raw, bbs[bi]);
                for &vid in &b.insts {
                    let inst = &f.insts[vid.0 as usize];
                    let ty = llvm_type(ctx.raw, types, inst.ty);
                    let v = match &inst.kind {
                        InstKind::ConstInt(n) => sys::LLVMConstInt(ty, *n, 0),
                        InstKind::ConstFloat(bits) => {
                            let val = if matches!(types.kind(inst.ty), TypeKind::F32) {
                                f32::from_bits(*bits as u32) as f64
                            } else {
                                f64::from_bits(*bits)
                            };
                            sys::LLVMConstReal(ty, val)
                        }
                        InstKind::ConstBool(bv) => {
                            sys::LLVMConstInt(sys::LLVMInt1TypeInContext(ctx.raw), *bv as u64, 0)
                        }
                        InstKind::ConstUnit => std::ptr::null_mut(),
                        InstKind::ConstBytes(bytes) => {
                            let gname = CString::new(format!(".str.{str_counter}")).unwrap();
                            str_counter += 1;
                            let cstr = sys::LLVMConstStringInContext(
                                ctx.raw,
                                bytes.as_ptr() as *const _,
                                bytes.len() as u32,
                                0, // NUL-terminated for C interop (`puts`, `printf`)
                            );
                            let gty = sys::LLVMTypeOf(cstr);
                            let glob = sys::LLVMAddGlobal(module.raw, gty, gname.as_ptr());
                            sys::LLVMSetInitializer(glob, cstr);
                            sys::LLVMSetGlobalConstant(glob, 1);
                            glob
                        }
                        InstKind::Param(idx) => sys::LLVMGetParam(fn_val, *idx),
                        InstKind::LoadLocal(lid) => {
                            let slot = local_slots[lid.0 as usize];
                            if f.locals[lid.0 as usize].is_inout_ptr {
                                let target_ptr = sys::LLVMBuildLoad2(builder.raw, ptr_ty, slot, empty.as_ptr());
                                sys::LLVMBuildLoad2(builder.raw, ty, target_ptr, empty.as_ptr())
                            } else {
                                sys::LLVMBuildLoad2(builder.raw, ty, slot, empty.as_ptr())
                            }
                        }
                        InstKind::LocalAddr(lid) => {
                            let slot = local_slots[lid.0 as usize];
                            if f.locals[lid.0 as usize].is_inout_ptr {
                                sys::LLVMBuildLoad2(builder.raw, ptr_ty, slot, empty.as_ptr())
                            } else {
                                slot
                            }
                        }
                        InstKind::LoadPtr(p, elem_ty) => {
                            let ety = llvm_type(ctx.raw, types, *elem_ty);
                            sys::LLVMBuildLoad2(builder.raw, ety, vals[p.0 as usize], empty.as_ptr())
                        }
                        InstKind::StoreLocal(lid, src) => {
                            let slot = local_slots[lid.0 as usize];
                            let sv = vals[src.0 as usize];
                            if f.locals[lid.0 as usize].is_inout_ptr
                                && !matches!(f.insts[src.0 as usize].kind, InstKind::Param(_))
                            {
                                let target_ptr = sys::LLVMBuildLoad2(builder.raw, ptr_ty, slot, empty.as_ptr());
                                sys::LLVMBuildStore(builder.raw, sv, target_ptr);
                            } else if !sv.is_null() {
                                sys::LLVMBuildStore(builder.raw, sv, slot);
                            }
                            std::ptr::null_mut()
                        }
                        InstKind::Add(a, b, _) => sys::LLVMBuildAdd(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::Sub(a, b, _) => sys::LLVMBuildSub(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::Mul(a, b, _) => sys::LLVMBuildMul(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::SDiv(a, b) => sys::LLVMBuildSDiv(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::UDiv(a, b) => sys::LLVMBuildUDiv(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::SRem(a, b) => sys::LLVMBuildSRem(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::URem(a, b) => sys::LLVMBuildURem(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::BitAnd(a, b) => sys::LLVMBuildAnd(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::BitOr(a, b) => sys::LLVMBuildOr(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::BitXor(a, b) => sys::LLVMBuildXor(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::Shl(a, b) => sys::LLVMBuildShl(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::LShr(a, b) => sys::LLVMBuildLShr(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::AShr(a, b) => sys::LLVMBuildAShr(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::Neg(a) => sys::LLVMBuildNeg(builder.raw, vals[a.0 as usize], empty.as_ptr()),
                        InstKind::Not(a) => sys::LLVMBuildNot(builder.raw, vals[a.0 as usize], empty.as_ptr()),
                        InstKind::FAdd(a, b) => sys::LLVMBuildFAdd(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::FSub(a, b) => sys::LLVMBuildFSub(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::FMul(a, b) => sys::LLVMBuildFMul(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::FDiv(a, b) => sys::LLVMBuildFDiv(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::FNeg(a) => sys::LLVMBuildFNeg(builder.raw, vals[a.0 as usize], empty.as_ptr()),
                        InstKind::ICmp(op, a, b) => {
                            let pred = match op {
                                IntCmp::Eq => sys::LLVMIntEQ,
                                IntCmp::Ne => sys::LLVMIntNE,
                                IntCmp::SLt => sys::LLVMIntSLT,
                                IntCmp::SLe => sys::LLVMIntSLE,
                                IntCmp::SGt => sys::LLVMIntSGT,
                                IntCmp::SGe => sys::LLVMIntSGE,
                                IntCmp::ULt => sys::LLVMIntULT,
                                IntCmp::ULe => sys::LLVMIntULE,
                                IntCmp::UGt => sys::LLVMIntUGT,
                                IntCmp::UGe => sys::LLVMIntUGE,
                            };
                            sys::LLVMBuildICmp(builder.raw, pred, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr())
                        }
                        InstKind::FCmp(op, a, b) => {
                            let pred = match op {
                                FloatCmp::Eq => sys::LLVMRealOEQ,
                                FloatCmp::Ne => sys::LLVMRealUNE,
                                FloatCmp::Lt => sys::LLVMRealOLT,
                                FloatCmp::Le => sys::LLVMRealOLE,
                                FloatCmp::Gt => sys::LLVMRealOGT,
                                FloatCmp::Ge => sys::LLVMRealOGE,
                            };
                            sys::LLVMBuildFCmp(builder.raw, pred, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr())
                        }
                        InstKind::Trunc(a) => sys::LLVMBuildTrunc(builder.raw, vals[a.0 as usize], ty, empty.as_ptr()),
                        InstKind::ZExt(a) => sys::LLVMBuildZExt(builder.raw, vals[a.0 as usize], ty, empty.as_ptr()),
                        InstKind::SExt(a) => sys::LLVMBuildSExt(builder.raw, vals[a.0 as usize], ty, empty.as_ptr()),
                        InstKind::IntToFloat(a, true) => sys::LLVMBuildSIToFP(builder.raw, vals[a.0 as usize], ty, empty.as_ptr()),
                        InstKind::IntToFloat(a, false) => sys::LLVMBuildUIToFP(builder.raw, vals[a.0 as usize], ty, empty.as_ptr()),
                        InstKind::FloatToInt(a, true) => sys::LLVMBuildFPToSI(builder.raw, vals[a.0 as usize], ty, empty.as_ptr()),
                        InstKind::FloatToInt(a, false) => sys::LLVMBuildFPToUI(builder.raw, vals[a.0 as usize], ty, empty.as_ptr()),
                        InstKind::FloatCast(a) => {
                            if matches!(types.kind(inst.ty), TypeKind::F32) {
                                sys::LLVMBuildFPTrunc(builder.raw, vals[a.0 as usize], ty, empty.as_ptr())
                            } else {
                                sys::LLVMBuildFPExt(builder.raw, vals[a.0 as usize], ty, empty.as_ptr())
                            }
                        }
                        InstKind::Call(callee, args) => {
                            let (cval, cty) = fn_vals[callee];
                            let mut llvm_args: Vec<sys::LLVMValueRef> =
                                args.iter().map(|a| vals[a.0 as usize]).collect();
                            sys::LLVMBuildCall2(
                                builder.raw,
                                cty,
                                cval,
                                llvm_args.as_mut_ptr(),
                                llvm_args.len() as u32,
                                empty.as_ptr(),
                            )
                        }
                    };
                    vals[vid.0 as usize] = v;
                }

                match b.term {
                    Terminator::Jump(t) => {
                        sys::LLVMBuildBr(builder.raw, bbs[t.0 as usize]);
                    }
                    Terminator::Branch {
                        cond,
                        then_bb,
                        else_bb,
                    } => {
                        sys::LLVMBuildCondBr(
                            builder.raw,
                            vals[cond.0 as usize],
                            bbs[then_bb.0 as usize],
                            bbs[else_bb.0 as usize],
                        );
                    }
                    Terminator::Return(Some(v)) => {
                        let rv = vals[v.0 as usize];
                        if rv.is_null() {
                            sys::LLVMBuildRetVoid(builder.raw);
                        } else {
                            sys::LLVMBuildRet(builder.raw, rv);
                        }
                    }
                    Terminator::Return(None) => {
                        sys::LLVMBuildRetVoid(builder.raw);
                    }
                    Terminator::Trap => {
                        sys::LLVMBuildCall2(
                            builder.raw,
                            trap_ty,
                            trap_fn,
                            std::ptr::null_mut(),
                            0,
                            empty.as_ptr(),
                        );
                        sys::LLVMBuildUnreachable(builder.raw);
                    }
                    Terminator::Unreachable => {
                        sys::LLVMBuildUnreachable(builder.raw);
                    }
                }
            }
        }
    }
}

impl CodegenBackend for LlvmBackend {
    fn name(&self) -> &'static str {
        "llvm-23-c-api"
    }

    fn compile_unit(
        &self,
        unit: &AirModule,
        types: &TypeInterner,
        target: &TargetSpec,
        opt: OptLevel,
        verify_ir: bool,
        emit_ir_text: bool,
    ) -> Result<ObjectArtifact, CodegenError> {
        let ctx = sys::LlvmContext::new();
        let module = sys::LlvmModule::new(&ctx, &unit.name);
        let builder = sys::LlvmBuilder::new(&ctx);
        let cg_level = match opt {
            OptLevel::Dev => sys::LLVMCodeGenLevelNone,
            OptLevel::Lean | OptLevel::ReleaseO2 => sys::LLVMCodeGenLevelDefault,
            OptLevel::ReleaseO3 => sys::LLVMCodeGenLevelAggressive,
        };
        let tm = sys::LlvmTargetMachine::new(
            &target.triple,
            &target.cpu,
            &target.features,
            cg_level,
            target.pic,
        )
        .map_err(CodegenError::new)?;
        tm.apply_to_module(&module, &target.triple)
            .map_err(CodegenError::new)?;

        lower_module(&ctx, &module, &builder, unit, types);

        if verify_ir || cfg!(debug_assertions) {
            module.verify().map_err(|e| {
                CodegenError::new(format!("LLVMVerifyModule failed: {e}\n{}", module.print_ir()))
            })?;
        }

        let passes = match opt {
            OptLevel::Dev => "default<O0>",
            OptLevel::Lean => "function(mem2reg,instcombine,simplifycfg,gvn,dce)",
            OptLevel::ReleaseO2 => "default<O2>",
            OptLevel::ReleaseO3 => "default<O3>",
        };
        tm.run_passes(&module, passes).map_err(CodegenError::new)?;

        let llvm_ir_text = emit_ir_text.then(|| module.print_ir());
        let bytes = tm.emit_object(&module).map_err(CodegenError::new)?;
        Ok(ObjectArtifact {
            bytes,
            backend_name: self.name(),
            llvm_ir_text,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llvm23_smoke_emits_valid_elf64() {
        let obj = LlvmBackend::smoke_test_elf().expect("LLVM 23 smoke test failed");
        assert!(obj.len() > 64);
        assert_eq!(&obj[0..4], b"\x7fELF");
        assert_eq!(obj[4], 2);
    }
}
