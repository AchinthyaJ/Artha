#![deny(unsafe_code)]

//! LLVM C API backend (ADR-004) with target-isolated initialization (`sys.rs`),
//! explicit ABI boundary (`abi.rs`), exact SysV AMD64 aggregate lowering
//! (`sysv.rs`), and proven-only alias attributes.

pub mod abi;
pub mod sys;
pub mod sysv;
pub mod win64;

use abi::{DirectKind, Eightbyte, FnAbi, PassAbi, RegClass};
use artha_ir::{
    AirModule, AliasProof, CodegenBackend, CodegenError, FloatCmp, InstKind, IntCmp,
    ObjectArtifact, OptLevel, OverflowMode, PointerWidth, TargetSpec, Terminator, UnwindMode,
};
use artha_sema::layout::{align_up, LayoutCache};
use artha_sema::{EnumDef, FuncId, ParamMode, StructDef, StructId, TypeId, TypeInterner, TypeKind};
use std::collections::HashMap;
use std::ffi::CString;

/// Returns the runtime LLVM library version reported by `LLVMGetVersion`.
pub fn llvm_version() -> &'static str {
    sys::llvm_version()
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SanitizeFlags {
    pub address: bool,
    pub undefined: bool,
    pub thread: bool,
}

pub struct LlvmBackend;

impl LlvmBackend {
    pub fn new() -> Self {
        LlvmBackend
    }

    pub fn smoke_test_elf() -> Result<Vec<u8>, CodegenError> {
        Self::smoke_test_object(&TargetSpec::linux_x86_64())
    }

    pub fn smoke_test_object(target: &TargetSpec) -> Result<Vec<u8>, CodegenError> {
        abi::validate_target_for_codegen(target, SanitizeFlags::default())?;
        let ctx = sys::LlvmContext::new();
        let module = sys::LlvmModule::new(&ctx, "artha_smoke");
        let builder = sys::LlvmBuilder::new(&ctx);
        let tm = sys::LlvmTargetMachine::new(
            target.arch,
            &target.triple,
            &target.cpu,
            &target.features,
            sys::LLVMCodeGenLevelDefault,
            target.pic,
        )
        .map_err(CodegenError::new)?;
        tm.apply_to_module(&module, &target.triple)
            .map_err(CodegenError::new)?;
        build_smoke_fn(&ctx, &module, &builder);
        module.verify().map_err(CodegenError::new)?;
        tm.run_passes(&module, "default<O2>").map_err(CodegenError::new)?;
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
    // SAFETY: Owned live LLVM handles.
    unsafe {
        let i32_ty = sys::LLVMInt32TypeInContext(ctx.raw);
        let mut params = [i32_ty, i32_ty];
        let fn_ty = sys::LLVMFunctionType(i32_ty, params.as_mut_ptr(), 2, 0);
        let f = sys::LLVMAddFunction(module.raw, fn_name.as_ptr(), fn_ty);
        let entry = sys::LLVMAppendBasicBlockInContext(ctx.raw, f, bb_name.as_ptr());
        sys::LLVMPositionBuilderAtEnd(builder.raw, entry);
        let sum = sys::LLVMBuildAdd(
            builder.raw,
            sys::LLVMGetParam(f, 0),
            sys::LLVMGetParam(f, 1),
            sum_name.as_ptr(),
        );
        sys::LLVMBuildRet(builder.raw, sum);
    }
}

#[allow(unsafe_code)]
unsafe fn llvm_eightbyte_ty(ctx: sys::LLVMContextRef, eb: Eightbyte) -> sys::LLVMTypeRef {
    match eb.class {
        RegClass::Sse => {
            if eb.has_f64 {
                sys::LLVMDoubleTypeInContext(ctx)
            } else if eb.f32_count >= 2 {
                sys::LLVMVectorType(sys::LLVMFloatTypeInContext(ctx), 2)
            } else {
                sys::LLVMFloatTypeInContext(ctx)
            }
        }
        _ => match eb.size {
            0..=1 => sys::LLVMInt8TypeInContext(ctx),
            2 => sys::LLVMInt16TypeInContext(ctx),
            3..=4 => sys::LLVMInt32TypeInContext(ctx),
            _ => sys::LLVMInt64TypeInContext(ctx),
        },
    }
}

#[allow(unsafe_code)]
unsafe fn llvm_ptr_int_ty(ctx: sys::LLVMContextRef, width: PointerWidth) -> sys::LLVMTypeRef {
    match width {
        PointerWidth::W32 => sys::LLVMInt32TypeInContext(ctx),
        PointerWidth::W64 => sys::LLVMInt64TypeInContext(ctx),
    }
}

#[allow(unsafe_code)]
unsafe fn llvm_type(
    ctx: sys::LLVMContextRef,
    types: &TypeInterner,
    struct_tys: &[sys::LLVMTypeRef],
    enum_tys: &[sys::LLVMTypeRef],
    ptr_width: PointerWidth,
    id: TypeId,
) -> sys::LLVMTypeRef {
    match types.kind(id) {
        TypeKind::Unit | TypeKind::Never => sys::LLVMVoidTypeInContext(ctx),
        TypeKind::Bool => sys::LLVMInt1TypeInContext(ctx),
        TypeKind::I8 | TypeKind::U8 => sys::LLVMInt8TypeInContext(ctx),
        TypeKind::I16 | TypeKind::U16 => sys::LLVMInt16TypeInContext(ctx),
        TypeKind::I32 | TypeKind::U32 | TypeKind::Char => sys::LLVMInt32TypeInContext(ctx),
        TypeKind::I64 | TypeKind::U64 => sys::LLVMInt64TypeInContext(ctx),
        TypeKind::ISize | TypeKind::USize => llvm_ptr_int_ty(ctx, ptr_width),
        TypeKind::F32 => sys::LLVMFloatTypeInContext(ctx),
        TypeKind::F64 => sys::LLVMDoubleTypeInContext(ctx),
        TypeKind::RawPtr { .. } => sys::LLVMPointerTypeInContext(ctx, 0),
        TypeKind::Array { elem, len } => {
            let ety = if matches!(types.kind(*elem), TypeKind::Unit | TypeKind::Never) {
                sys::LLVMArrayType2(sys::LLVMInt8TypeInContext(ctx), 0)
            } else {
                llvm_type(ctx, types, struct_tys, enum_tys, ptr_width, *elem)
            };
            sys::LLVMArrayType2(ety, *len)
        }
        TypeKind::Slice { .. } => {
            let mut els = [
                sys::LLVMPointerTypeInContext(ctx, 0),
                llvm_ptr_int_ty(ctx, ptr_width),
            ];
            sys::LLVMStructTypeInContext(ctx, els.as_mut_ptr(), 2, 0)
        }
        // { ptr, len, cap } parameterized by target pointer width.
        TypeKind::GrowArray { .. } => {
            let pi = llvm_ptr_int_ty(ctx, ptr_width);
            let mut els = [sys::LLVMPointerTypeInContext(ctx, 0), pi, pi];
            sys::LLVMStructTypeInContext(ctx, els.as_mut_ptr(), 3, 0)
        }
        TypeKind::Struct(sid) => struct_tys[sid.0 as usize],
        TypeKind::Enum(eid) => enum_tys[eid.0 as usize],
        TypeKind::Error => sys::LLVMInt32TypeInContext(ctx),
    }
}

#[allow(unsafe_code)]
unsafe fn build_aggregate_types(
    ctx: sys::LLVMContextRef,
    types: &TypeInterner,
    structs: &[StructDef],
    enums: &[EnumDef],
    layouts: &mut LayoutCache,
    ptr_width: PointerWidth,
) -> (Vec<sys::LLVMTypeRef>, Vec<Vec<u32>>, Vec<sys::LLVMTypeRef>) {
    let mut llvm_structs: Vec<sys::LLVMTypeRef> = vec![std::ptr::null_mut(); structs.len()];
    let mut logical_to_phys: Vec<Vec<u32>> = vec![Vec::new(); structs.len()];
    let mut llvm_enums: Vec<sys::LLVMTypeRef> = vec![std::ptr::null_mut(); enums.len()];

    // Pre-build enum representations as `{ i8/i32, [pad x i8], [payload x i8] }` (exact LayoutCache match).
    for (i, ed) in enums.iter().enumerate() {
        let lay = layouts.layout_of_all(ed.ty_id, types, structs, enums);
        let tag_ty = if lay.enum_tag_size <= 1 {
            sys::LLVMInt8TypeInContext(ctx)
        } else {
            sys::LLVMInt32TypeInContext(ctx)
        };
        if lay.enum_payload_size == 0 {
            llvm_enums[i] = tag_ty;
        } else {
            // Use aligned integer chunk matching `lay.align` so LLVM enforces exact enum alignment.
            let chunk_bytes = lay.align.min(8);
            let chunk_ty = match chunk_bytes {
                1 => sys::LLVMInt8TypeInContext(ctx),
                2 => sys::LLVMInt16TypeInContext(ctx),
                4 => sys::LLVMInt32TypeInContext(ctx),
                _ => sys::LLVMInt64TypeInContext(ctx),
            };
            let n_chunks = align_up(lay.size, chunk_bytes) / chunk_bytes;
            let arr_ty = sys::LLVMArrayType2(chunk_ty, n_chunks);
            let mut els = [arr_ty];
            llvm_enums[i] = sys::LLVMStructTypeInContext(ctx, els.as_mut_ptr(), 1, 0);
        }
    }

    unsafe fn ensure_struct(
        sid: StructId,
        ctx: sys::LLVMContextRef,
        types: &TypeInterner,
        structs: &[StructDef],
        enums: &[EnumDef],
        layouts: &mut LayoutCache,
        llvm_structs: &mut [sys::LLVMTypeRef],
        llvm_enums: &[sys::LLVMTypeRef],
        logical_to_phys: &mut [Vec<u32>],
        ptr_width: PointerWidth,
    ) -> sys::LLVMTypeRef {
        if !llvm_structs[sid.0 as usize].is_null() {
            return llvm_structs[sid.0 as usize];
        }
        let def = &structs[sid.0 as usize];
        let lay = layouts.layout_of_all(def.ty_id, types, structs, enums);
        let mut l2p = vec![0u32; def.fields.len()];
        let mut elems = Vec::with_capacity(def.fields.len());
        for (phys_idx, &log_idx) in lay.physical_order.iter().enumerate() {
            l2p[log_idx] = phys_idx as u32;
            let fty = def.fields[log_idx].ty;
            let lt = match types.kind(fty) {
                TypeKind::Unit | TypeKind::Never => {
                    sys::LLVMArrayType2(sys::LLVMInt8TypeInContext(ctx), 0)
                }
                TypeKind::Struct(child) => ensure_struct(
                    *child,
                    ctx,
                    types,
                    structs,
                    enums,
                    layouts,
                    llvm_structs,
                    llvm_enums,
                    logical_to_phys,
                    ptr_width,
                ),
                _ => llvm_type(ctx, types, llvm_structs, llvm_enums, ptr_width, fty),
            };
            elems.push(lt);
        }
        let st = sys::LLVMStructTypeInContext(ctx, elems.as_mut_ptr(), elems.len() as u32, 0);
        llvm_structs[sid.0 as usize] = st;
        logical_to_phys[sid.0 as usize] = l2p;
        st
    }

    for i in 0..structs.len() {
        ensure_struct(
            StructId(i as u32),
            ctx,
            types,
            structs,
            enums,
            layouts,
            &mut llvm_structs,
            &llvm_enums,
            &mut logical_to_phys,
            ptr_width,
        );
    }
    (llvm_structs, logical_to_phys, llvm_enums)
}

#[allow(unsafe_code)]
fn lower_module(
    ctx: &sys::LlvmContext,
    module: &sys::LlvmModule,
    builder: &sys::LlvmBuilder,
    unit: &AirModule,
    types: &TypeInterner,
    structs: &[StructDef],
    enums: &[EnumDef],
    layouts: &mut LayoutCache,
    target: &TargetSpec,
    defined_range: Option<std::ops::Range<usize>>,
    cross_cgu_called: &std::collections::HashSet<FuncId>,
    sanitize: SanitizeFlags,
) -> Result<(), CodegenError> {
    let empty = CString::new("").unwrap();
    let ptr_width = target.pointer_width;

    // SAFETY: All LLVM handles live across this call; CStrings outlive LLVM uses.
    unsafe {
        let ptr_ty = sys::LLVMPointerTypeInContext(ctx.raw, 0);
        let void_ty = sys::LLVMVoidTypeInContext(ctx.raw);
        let i64_ty = sys::LLVMInt64TypeInContext(ctx.raw);
        let ptr_int_ty = llvm_ptr_int_ty(ctx.raw, ptr_width);
        let nounwind_kind = sys::LLVMGetEnumAttributeKindForName(b"nounwind".as_ptr() as *const _, 8);
        let noalias_kind = sys::LLVMGetEnumAttributeKindForName(b"noalias".as_ptr() as *const _, 7);
        let readonly_kind = sys::LLVMGetEnumAttributeKindForName(b"readonly".as_ptr() as *const _, 8);
        let sret_kind = sys::LLVMGetEnumAttributeKindForName(b"sret".as_ptr() as *const _, 4);
        let byval_kind = sys::LLVMGetEnumAttributeKindForName(b"byval".as_ptr() as *const _, 5);
        let align_kind = sys::LLVMGetEnumAttributeKindForName(b"align".as_ptr() as *const _, 5);
        let sanitize_address_kind =
            sys::LLVMGetEnumAttributeKindForName(b"sanitize_address".as_ptr() as *const _, 16);
        let sanitize_thread_kind =
            sys::LLVMGetEnumAttributeKindForName(b"sanitize_thread".as_ptr() as *const _, 15);

        let (struct_tys, l2p, enum_tys) =
            build_aggregate_types(ctx.raw, types, structs, enums, layouts, ptr_width);
        let i8_ty = sys::LLVMInt8TypeInContext(ctx.raw);
        let i32_ty = sys::LLVMInt32TypeInContext(ctx.raw);

        let trap_name = CString::new("llvm.trap").unwrap();
        let trap_ty = sys::LLVMFunctionType(void_ty, std::ptr::null_mut(), 0, 0);
        let trap_fn = sys::LLVMAddFunction(module.raw, trap_name.as_ptr(), trap_ty);

        let mut fn_vals: HashMap<FuncId, (sys::LLVMValueRef, sys::LLVMTypeRef, FnAbi)> = HashMap::new();

        // Only declare functions defined in or called by this CGU (avoids O(N * CGUs) dead decls!).
        let needed_fns: Option<std::collections::HashSet<FuncId>> = defined_range.as_ref().map(|range| {
            let mut set = std::collections::HashSet::new();
            for (fn_idx, f) in unit.fns.iter().enumerate() {
                if !f.is_extern_c && range.contains(&fn_idx) {
                    set.insert(f.id);
                    for inst in &f.insts {
                        if let InstKind::Call(callee, _) | InstKind::FnAddr(callee) = inst.kind {
                            set.insert(callee);
                        }
                    }
                }
            }
            set
        });

        // Pass 1: declare needed functions using exact SysV AMD64 coerced signatures.
        for f in &unit.fns {
            if let Some(ref need) = needed_fns {
                if !need.contains(&f.id) {
                    continue;
                }
            }
            let p_pairs: Vec<(TypeId, bool)> = f
                .params
                .iter()
                .map(|p| (p.ty, p.mode == ParamMode::Inout))
                .collect();
            let abi = abi::classify_fn_for_target(
                target,
                &f.name,
                f.is_extern_c,
                &p_pairs,
                f.ret,
                types,
                structs,
                enums,
                layouts,
            )?;

            let mut llvm_params: Vec<sys::LLVMTypeRef> = Vec::new();
            let mut attr_queue: Vec<(u32, sys::LLVMAttributeRef)> = Vec::new();

            let ret_ty = match &abi.ret {
                PassAbi::Ignore => void_ty,
                PassAbi::IndirectSret => {
                    let sret_ty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, f.ret);
                    let sret_lay = layouts.layout_of_all(f.ret, types, structs, enums);
                    llvm_params.push(ptr_ty);
                    if sret_kind != 0 {
                        attr_queue.push((1, sys::LLVMCreateTypeAttribute(ctx.raw, sret_kind, sret_ty)));
                    }
                    if align_kind != 0 {
                        attr_queue.push((1, sys::LLVMCreateEnumAttribute(ctx.raw, align_kind, sret_lay.align.max(1))));
                    }
                    void_ty
                }
                PassAbi::Direct(DirectKind::Scalar) => {
                    llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, f.ret)
                }
                PassAbi::Direct(DirectKind::One(eb)) => llvm_eightbyte_ty(ctx.raw, *eb),
                PassAbi::Direct(DirectKind::Two(e0, e1)) => {
                    let mut els = [llvm_eightbyte_ty(ctx.raw, *e0), llvm_eightbyte_ty(ctx.raw, *e1)];
                    sys::LLVMStructTypeInContext(ctx.raw, els.as_mut_ptr(), 2, 0)
                }
                PassAbi::IndirectByVal | PassAbi::IndirectPtr => unreachable!(),
            };
            // The process entry point is always a C `int main(...)`. An Artha
            // `fn main():` with no declared return type lowers to a void Artha
            // function, but the OS/libc still reads the exit code out of the
            // register an `i32`-returning `main` would use; emit `ret i32 0`
            // there instead of `ret void` so the process exit code is 0/defined
            // rather than whatever garbage was left in that register.
            let is_void_main = f.name == "main" && ret_ty == void_ty;
            let ret_ty = if is_void_main { i32_ty } else { ret_ty };

            for (pi, p) in f.params.iter().enumerate() {
                let p_abi = &abi.args[pi];
                let param_start_idx = llvm_params.len() as u32 + 1;
                match p_abi {
                    PassAbi::Ignore => {}
                    PassAbi::IndirectByVal => {
                        let agg_ty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, p.ty);
                        let lay = layouts.layout_of_all(p.ty, types, structs, enums);
                        llvm_params.push(ptr_ty);
                        if byval_kind != 0 {
                            attr_queue.push((param_start_idx, sys::LLVMCreateTypeAttribute(ctx.raw, byval_kind, agg_ty)));
                        }
                        if align_kind != 0 {
                            attr_queue.push((param_start_idx, sys::LLVMCreateEnumAttribute(ctx.raw, align_kind, lay.align.max(1))));
                        }
                    }
                    PassAbi::IndirectPtr => {
                        let lay = layouts.layout_of_all(p.ty, types, structs, enums);
                        llvm_params.push(ptr_ty);
                        if align_kind != 0 {
                            attr_queue.push((param_start_idx, sys::LLVMCreateEnumAttribute(ctx.raw, align_kind, lay.align.max(1))));
                        }
                    }
                    PassAbi::Direct(DirectKind::Scalar) => {
                        if p.mode == ParamMode::Inout {
                            llvm_params.push(ptr_ty);
                        } else {
                            llvm_params.push(llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, p.ty));
                        }
                        // Correction 1: emit `noalias`/`readonly` ONLY when proven!
                        match p.alias_proof {
                            AliasProof::None => {}
                            AliasProof::ProvenExclusive if noalias_kind != 0 => {
                                attr_queue.push((param_start_idx, sys::LLVMCreateEnumAttribute(ctx.raw, noalias_kind, 0)));
                            }
                            AliasProof::ProvenReadonly if readonly_kind != 0 => {
                                attr_queue.push((param_start_idx, sys::LLVMCreateEnumAttribute(ctx.raw, readonly_kind, 0)));
                            }
                            _ => {}
                        }
                    }
                    PassAbi::Direct(DirectKind::One(eb)) => {
                        llvm_params.push(llvm_eightbyte_ty(ctx.raw, *eb));
                    }
                    PassAbi::Direct(DirectKind::Two(e0, e1)) => {
                        llvm_params.push(llvm_eightbyte_ty(ctx.raw, *e0));
                        llvm_params.push(llvm_eightbyte_ty(ctx.raw, *e1));
                    }
                    PassAbi::IndirectSret => unreachable!(),
                }
            }

            let fn_ty = sys::LLVMFunctionType(ret_ty, llvm_params.as_mut_ptr(), llvm_params.len() as u32, 0);
            let cname = CString::new(f.name.as_str()).expect("function name contains NUL");
            let fn_val = sys::LLVMAddFunction(module.raw, cname.as_ptr(), fn_ty);
            if matches!(f.unwind, UnwindMode::Abort) && nounwind_kind != 0 {
                sys::LLVMAddAttributeAtIndex(
                    fn_val,
                    sys::LLVMAttributeFunctionIndex,
                    sys::LLVMCreateEnumAttribute(ctx.raw, nounwind_kind, 0),
                );
            }
            if !f.is_extern_c {
                if sanitize.address && sanitize_address_kind != 0 {
                    sys::LLVMAddAttributeAtIndex(
                        fn_val,
                        sys::LLVMAttributeFunctionIndex,
                        sys::LLVMCreateEnumAttribute(ctx.raw, sanitize_address_kind, 0),
                    );
                }
                if sanitize.thread && sanitize_thread_kind != 0 {
                    sys::LLVMAddAttributeAtIndex(
                        fn_val,
                        sys::LLVMAttributeFunctionIndex,
                        sys::LLVMCreateEnumAttribute(ctx.raw, sanitize_thread_kind, 0),
                    );
                }
            }
            for (idx, attr) in attr_queue {
                sys::LLVMAddAttributeAtIndex(fn_val, idx, attr);
            }
            fn_vals.insert(f.id, (fn_val, fn_ty, abi));
        }

        // Helper to coerce between an aggregate value in memory (alloca ptr) and SysV coerced LLVM type.
        let mut str_counter = 0u32;
        let mut printf_cache: Option<(sys::LLVMValueRef, sys::LLVMTypeRef)> = None;
        let mut ensure_printf = || -> (sys::LLVMValueRef, sys::LLVMTypeRef) {
            if let Some(p) = printf_cache {
                return p;
            }
            let name = CString::new("printf").unwrap();
            let i32_ty = sys::LLVMInt32TypeInContext(ctx.raw);
            let mut ps = [ptr_ty];
            let fty = sys::LLVMFunctionType(i32_ty, ps.as_mut_ptr(), 1, 1);
            let fval = sys::LLVMAddFunction(module.raw, name.as_ptr(), fty);
            if nounwind_kind != 0 {
                sys::LLVMAddAttributeAtIndex(
                    fval,
                    sys::LLVMAttributeFunctionIndex,
                    sys::LLVMCreateEnumAttribute(ctx.raw, nounwind_kind, 0),
                );
            }
            printf_cache = Some((fval, fty));
            (fval, fty)
        };
        let mut make_cstr = |bytes: &[u8]| -> sys::LLVMValueRef {
            let gname = CString::new(format!(".str.{str_counter}")).unwrap();
            str_counter += 1;
            let cstr = sys::LLVMConstStringInContext(ctx.raw, bytes.as_ptr() as *const _, bytes.len() as u32, 0);
            let glob = sys::LLVMAddGlobal(module.raw, sys::LLVMTypeOf(cstr), gname.as_ptr());
            sys::LLVMSetInitializer(glob, cstr);
            sys::LLVMSetGlobalConstant(glob, 1);
            sys::LLVMSetLinkage(glob, sys::LLVMInternalLinkage);
            glob
        };
        for (fn_idx, f) in unit.fns.iter().enumerate() {
            if f.is_extern_c {
                continue;
            }
            if let Some(ref range) = defined_range {
                if !range.contains(&fn_idx) {
                    continue;
                }
            }
            let (fn_val, _, abi) = fn_vals[&f.id].clone();
            if unit.entry_fn.is_some()
                && !f.no_mangle
                && f.name != "main"
                && !cross_cgu_called.contains(&f.id)
            {
                sys::LLVMSetLinkage(fn_val, sys::LLVMInternalLinkage);
            }
            let is_void_main = f.name == "main" && abi.ret == PassAbi::Ignore;
            let mut bbs = Vec::with_capacity(f.blocks.len());
            for bi in 0..f.blocks.len() {
                let bname = CString::new(format!("bb{bi}")).unwrap();
                bbs.push(sys::LLVMAppendBasicBlockInContext(ctx.raw, fn_val, bname.as_ptr()));
            }

            sys::LLVMPositionBuilderAtEnd(builder.raw, bbs[0]);
            let entry_builder = sys::LlvmBuilder::new(ctx);
            let entry_bb = bbs[0];
            let entry_alloca = |aty: sys::LLVMTypeRef| -> sys::LLVMValueRef {
                let first = sys::LLVMGetFirstInstruction(entry_bb);
                if !first.is_null() {
                    sys::LLVMPositionBuilderBefore(entry_builder.raw, first);
                } else {
                    sys::LLVMPositionBuilderAtEnd(entry_builder.raw, entry_bb);
                }
                sys::LLVMBuildAlloca(entry_builder.raw, aty, empty.as_ptr())
            };
            let mut local_slots = Vec::with_capacity(f.locals.len());
            for l in &f.locals {
                if !l.is_inout_ptr && matches!(types.kind(l.ty), TypeKind::Unit | TypeKind::Never) {
                    local_slots.push(std::ptr::null_mut());
                    continue;
                }
                let slot_ty = if l.is_inout_ptr {
                    ptr_ty
                } else {
                    llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, l.ty)
                };
                let lname = CString::new(format!("l{}", l.id.0)).unwrap();
                local_slots.push(sys::LLVMBuildAlloca(builder.raw, slot_ty, lname.as_ptr()));
            }

            // Pre-map logical param index -> reconstructed LLVM value matching `p.ty` (or `ptr` for inout).
            let mut llvm_arg_cursor: u32 = if abi.ret == PassAbi::IndirectSret { 1 } else { 0 };
            let mut param_rebuilt: Vec<sys::LLVMValueRef> = Vec::with_capacity(f.params.len());
            for (pi, p) in f.params.iter().enumerate() {
                let p_abi = &abi.args[pi];
                let val = match p_abi {
                    PassAbi::Ignore => std::ptr::null_mut(),
                    PassAbi::Direct(DirectKind::Scalar) => {
                        let v = sys::LLVMGetParam(fn_val, llvm_arg_cursor);
                        llvm_arg_cursor += 1;
                        v
                    }
                    PassAbi::IndirectByVal | PassAbi::IndirectPtr => {
                        let src_ptr = sys::LLVMGetParam(fn_val, llvm_arg_cursor);
                        llvm_arg_cursor += 1;
                        let st_ty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, p.ty);
                        sys::LLVMBuildLoad2(builder.raw, st_ty, src_ptr, empty.as_ptr())
                    }
                    PassAbi::Direct(DirectKind::One(eb)) => {
                        let raw_eb = sys::LLVMGetParam(fn_val, llvm_arg_cursor);
                        llvm_arg_cursor += 1;
                        let st_ty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, p.ty);
                        let eb_ty = llvm_eightbyte_ty(ctx.raw, *eb);
                        let lay = layouts.layout_of_all(p.ty, types, structs, enums);
                        let buf_ty = if lay.size <= 8 { eb_ty } else { st_ty };
                        let tmp = entry_alloca(buf_ty);
                        sys::LLVMBuildStore(builder.raw, raw_eb, tmp);
                        sys::LLVMBuildLoad2(builder.raw, st_ty, tmp, empty.as_ptr())
                    }
                    PassAbi::Direct(DirectKind::Two(e0, e1)) => {
                        let r0 = sys::LLVMGetParam(fn_val, llvm_arg_cursor);
                        let r1 = sys::LLVMGetParam(fn_val, llvm_arg_cursor + 1);
                        llvm_arg_cursor += 2;
                        let st_ty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, p.ty);
                        let mut pair_els = [llvm_eightbyte_ty(ctx.raw, *e0), llvm_eightbyte_ty(ctx.raw, *e1)];
                        let pair_ty = sys::LLVMStructTypeInContext(ctx.raw, pair_els.as_mut_ptr(), 2, 0);
                        let tmp = entry_alloca(pair_ty);
                        let p0 = sys::LLVMBuildStructGEP2(builder.raw, pair_ty, tmp, 0, empty.as_ptr());
                        let p1 = sys::LLVMBuildStructGEP2(builder.raw, pair_ty, tmp, 1, empty.as_ptr());
                        sys::LLVMBuildStore(builder.raw, r0, p0);
                        sys::LLVMBuildStore(builder.raw, r1, p1);
                        sys::LLVMBuildLoad2(builder.raw, st_ty, tmp, empty.as_ptr())
                    }
                    PassAbi::IndirectSret => unreachable!(),
                };
                param_rebuilt.push(val);
            }

            let mut vals: Vec<sys::LLVMValueRef> = vec![std::ptr::null_mut(); f.insts.len()];

            for (bi, b) in f.blocks.iter().enumerate() {
                sys::LLVMPositionBuilderAtEnd(builder.raw, bbs[bi]);
                for &vid in &b.insts {
                    let inst = &f.insts[vid.0 as usize];
                    let ty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, inst.ty);
                    let v = match &inst.kind {
                        InstKind::ConstInt(n) => {
                            let bits = artha_ir::int_bits(types.kind(inst.ty));
                            let masked = if bits > 0 && bits < 64 {
                                *n & ((1u64 << bits) - 1)
                            } else {
                                *n
                            };
                            sys::LLVMConstInt(ty, masked, 0)
                        }
                        InstKind::ConstFloat(bits) => {
                            sys::LLVMConstReal(ty, f64::from_bits(*bits))
                        }
                        InstKind::ConstBool(bv) => {
                            sys::LLVMConstInt(sys::LLVMInt1TypeInContext(ctx.raw), *bv as u64, 0)
                        }
                        InstKind::ConstUnit => std::ptr::null_mut(),
                        InstKind::ConstBytes(bytes) => make_cstr(bytes),
                        InstKind::Param(idx) => param_rebuilt[*idx as usize],
                        InstKind::LoadLocal(lid) => {
                            let slot = local_slots[lid.0 as usize];
                            if slot.is_null() {
                                std::ptr::null_mut()
                            } else if f.locals[lid.0 as usize].is_inout_ptr {
                                let tptr = sys::LLVMBuildLoad2(builder.raw, ptr_ty, slot, empty.as_ptr());
                                sys::LLVMBuildLoad2(builder.raw, ty, tptr, empty.as_ptr())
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
                        InstKind::FieldAddr(base_ptr, sid, log_idx) => {
                            let phys = l2p[sid.0 as usize][*log_idx];
                            sys::LLVMBuildStructGEP2(
                                builder.raw,
                                struct_tys[sid.0 as usize],
                                vals[base_ptr.0 as usize],
                                phys,
                                empty.as_ptr(),
                            )
                        }
                        InstKind::LoadPtr(p, elem_ty) => {
                            if matches!(types.kind(*elem_ty), TypeKind::Unit | TypeKind::Never) {
                                std::ptr::null_mut()
                            } else {
                                let ety = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, *elem_ty);
                                sys::LLVMBuildLoad2(builder.raw, ety, vals[p.0 as usize], empty.as_ptr())
                            }
                        }
                        InstKind::StorePtr(p, v) => {
                            let vv = vals[v.0 as usize];
                            if !vv.is_null() {
                                sys::LLVMBuildStore(builder.raw, vv, vals[p.0 as usize]);
                            }
                            std::ptr::null_mut()
                        }
                        InstKind::PtrAdd(p, elem_ty, off) => {
                            if matches!(types.kind(*elem_ty), TypeKind::Unit | TypeKind::Never) {
                                vals[p.0 as usize]
                            } else {
                                let ety = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, *elem_ty);
                                let mut idxs = [vals[off.0 as usize]];
                                sys::LLVMBuildGEP2(builder.raw, ety, vals[p.0 as usize], idxs.as_mut_ptr(), 1, empty.as_ptr())
                            }
                        }
                        InstKind::PtrToInt(p) => {
                            sys::LLVMBuildPtrToInt(builder.raw, vals[p.0 as usize], ty, empty.as_ptr())
                        }
                        InstKind::IntToPtr(v) => {
                            sys::LLVMBuildIntToPtr(builder.raw, vals[v.0 as usize], ty, empty.as_ptr())
                        }
                        InstKind::StoreLocal(lid, src) => {
                            let slot = local_slots[lid.0 as usize];
                            let sv = vals[src.0 as usize];
                            if f.locals[lid.0 as usize].is_inout_ptr
                                && !matches!(f.insts[src.0 as usize].kind, InstKind::Param(_))
                            {
                                if !sv.is_null() {
                                    let tptr = sys::LLVMBuildLoad2(builder.raw, ptr_ty, slot, empty.as_ptr());
                                    sys::LLVMBuildStore(builder.raw, sv, tptr);
                                }
                            } else if !sv.is_null() {
                                sys::LLVMBuildStore(builder.raw, sv, slot);
                            }
                            std::ptr::null_mut()
                        }
                        InstKind::StoreField(lid, path, src) => {
                            let sv = vals[src.0 as usize];
                            if !sv.is_null() {
                                let mut cur_ptr = if f.locals[lid.0 as usize].is_inout_ptr {
                                    sys::LLVMBuildLoad2(builder.raw, ptr_ty, local_slots[lid.0 as usize], empty.as_ptr())
                                } else {
                                    local_slots[lid.0 as usize]
                                };
                                for &(sid, log_idx) in path {
                                    let phys = l2p[sid.0 as usize][log_idx];
                                    cur_ptr = sys::LLVMBuildStructGEP2(
                                        builder.raw,
                                        struct_tys[sid.0 as usize],
                                        cur_ptr,
                                        phys,
                                        empty.as_ptr(),
                                    );
                                }
                                sys::LLVMBuildStore(builder.raw, sv, cur_ptr);
                            }
                            std::ptr::null_mut()
                        }
                        InstKind::StoreElem {
                            local,
                            field_path,
                            index,
                            elem_ty,
                            len,
                            value,
                        } => {
                            let vv = vals[value.0 as usize];
                            if !vv.is_null() {
                                let mut cur_ptr = if f.locals[local.0 as usize].is_inout_ptr {
                                    sys::LLVMBuildLoad2(builder.raw, ptr_ty, local_slots[local.0 as usize], empty.as_ptr())
                                } else {
                                    local_slots[local.0 as usize]
                                };
                                for &(sid, log_idx) in field_path {
                                    let phys = l2p[sid.0 as usize][log_idx];
                                    cur_ptr = sys::LLVMBuildStructGEP2(
                                        builder.raw,
                                        struct_tys[sid.0 as usize],
                                        cur_ptr,
                                        phys,
                                        empty.as_ptr(),
                                    );
                                }
                                let ety = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, *elem_ty);
                                let aty = sys::LLVMArrayType2(ety, *len);
                                let mut idxs = [sys::LLVMConstInt(i64_ty, 0, 0), vals[index.0 as usize]];
                                let ep = sys::LLVMBuildGEP2(builder.raw, aty, cur_ptr, idxs.as_mut_ptr(), 2, empty.as_ptr());
                                sys::LLVMBuildStore(builder.raw, vv, ep);
                            }
                            std::ptr::null_mut()
                        }
                        InstKind::MakeArray(elem_ty, elems) => {
                            let ety = if matches!(types.kind(*elem_ty), TypeKind::Unit | TypeKind::Never) {
                                sys::LLVMArrayType2(i8_ty, 0)
                            } else {
                                llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, *elem_ty)
                            };
                            let aty = sys::LLVMArrayType2(ety, elems.len() as u64);
                            let tmp = entry_alloca(aty);
                            for (idx, &ev) in elems.iter().enumerate() {
                                let vv = vals[ev.0 as usize];
                                if !vv.is_null() {
                                    let mut idxs = [sys::LLVMConstInt(i64_ty, 0, 0), sys::LLVMConstInt(i64_ty, idx as u64, 0)];
                                    let ep = sys::LLVMBuildGEP2(builder.raw, aty, tmp, idxs.as_mut_ptr(), 2, empty.as_ptr());
                                    sys::LLVMBuildStore(builder.raw, vv, ep);
                                }
                            }
                            sys::LLVMBuildLoad2(builder.raw, aty, tmp, empty.as_ptr())
                        }
                        InstKind::LoadElem {
                            base,
                            elem_ty,
                            len,
                            index,
                        } => {
                            let ety = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, *elem_ty);
                            let aty = sys::LLVMArrayType2(ety, *len);
                            let tmp = entry_alloca(aty);
                            sys::LLVMBuildStore(builder.raw, vals[base.0 as usize], tmp);
                            let mut idxs = [sys::LLVMConstInt(i64_ty, 0, 0), vals[index.0 as usize]];
                            let ep = sys::LLVMBuildGEP2(builder.raw, aty, tmp, idxs.as_mut_ptr(), 2, empty.as_ptr());
                            sys::LLVMBuildLoad2(builder.raw, ety, ep, empty.as_ptr())
                        }
                        InstKind::LoadLocalElem {
                            local,
                            field_path,
                            elem_ty,
                            len,
                            index,
                        } => {
                            let mut cur_ptr = if f.locals[local.0 as usize].is_inout_ptr {
                                sys::LLVMBuildLoad2(builder.raw, ptr_ty, local_slots[local.0 as usize], empty.as_ptr())
                            } else {
                                local_slots[local.0 as usize]
                            };
                            for &(sid, log_idx) in field_path {
                                let phys = l2p[sid.0 as usize][log_idx];
                                cur_ptr = sys::LLVMBuildStructGEP2(
                                    builder.raw,
                                    struct_tys[sid.0 as usize],
                                    cur_ptr,
                                    phys,
                                    empty.as_ptr(),
                                );
                            }
                            let ety = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, *elem_ty);
                            let aty = sys::LLVMArrayType2(ety, *len);
                            let mut idxs = [sys::LLVMConstInt(i64_ty, 0, 0), vals[index.0 as usize]];
                            let ep = sys::LLVMBuildGEP2(builder.raw, aty, cur_ptr, idxs.as_mut_ptr(), 2, empty.as_ptr());
                            sys::LLVMBuildLoad2(builder.raw, ety, ep, empty.as_ptr())
                        }
                        InstKind::SliceFromLocal { local, len, .. } => {
                            let slot = local_slots[local.0 as usize];
                            let mut els = [ptr_ty, ptr_int_ty];
                            let sl_ty = sys::LLVMStructTypeInContext(ctx.raw, els.as_mut_ptr(), 2, 0);
                            let tmp = entry_alloca(sl_ty);
                            let p0 = sys::LLVMBuildStructGEP2(builder.raw, sl_ty, tmp, 0, empty.as_ptr());
                            let p1 = sys::LLVMBuildStructGEP2(builder.raw, sl_ty, tmp, 1, empty.as_ptr());
                            sys::LLVMBuildStore(builder.raw, slot, p0);
                            sys::LLVMBuildStore(builder.raw, sys::LLVMConstInt(ptr_int_ty, *len, 0), p1);
                            sys::LLVMBuildLoad2(builder.raw, sl_ty, tmp, empty.as_ptr())
                        }
                        InstKind::SliceFromPtrLen { ptr, len } => {
                            let mut els = [ptr_ty, ptr_int_ty];
                            let sl_ty = sys::LLVMStructTypeInContext(ctx.raw, els.as_mut_ptr(), 2, 0);
                            let tmp = entry_alloca(sl_ty);
                            let p0 = sys::LLVMBuildStructGEP2(builder.raw, sl_ty, tmp, 0, empty.as_ptr());
                            let p1 = sys::LLVMBuildStructGEP2(builder.raw, sl_ty, tmp, 1, empty.as_ptr());
                            sys::LLVMBuildStore(builder.raw, vals[ptr.0 as usize], p0);
                            sys::LLVMBuildStore(builder.raw, vals[len.0 as usize], p1);
                            sys::LLVMBuildLoad2(builder.raw, sl_ty, tmp, empty.as_ptr())
                        }
                        InstKind::SliceLen(sl) => {
                            sys::LLVMBuildExtractValue(builder.raw, vals[sl.0 as usize], 1, empty.as_ptr())
                        }
                        InstKind::SlicePtr(sl) => {
                            sys::LLVMBuildExtractValue(builder.raw, vals[sl.0 as usize], 0, empty.as_ptr())
                        }
                        InstKind::SliceLoad { slice, elem_ty, index } => {
                            let ety = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, *elem_ty);
                            let base_ptr = sys::LLVMBuildExtractValue(builder.raw, vals[slice.0 as usize], 0, empty.as_ptr());
                            let mut idxs = [vals[index.0 as usize]];
                            let ep = sys::LLVMBuildGEP2(builder.raw, ety, base_ptr, idxs.as_mut_ptr(), 1, empty.as_ptr());
                            sys::LLVMBuildLoad2(builder.raw, ety, ep, empty.as_ptr())
                        }
                        InstKind::SliceStore { slice_local, elem_ty, index, value } => {
                            let vv = vals[value.0 as usize];
                            if !vv.is_null() {
                                let ety = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, *elem_ty);
                                let mut els = [ptr_ty, ptr_int_ty];
                                let sl_ty = sys::LLVMStructTypeInContext(ctx.raw, els.as_mut_ptr(), 2, 0);
                                let sl_val = sys::LLVMBuildLoad2(builder.raw, sl_ty, local_slots[slice_local.0 as usize], empty.as_ptr());
                                let base_ptr = sys::LLVMBuildExtractValue(builder.raw, sl_val, 0, empty.as_ptr());
                                let mut idxs = [vals[index.0 as usize]];
                                let ep = sys::LLVMBuildGEP2(builder.raw, ety, base_ptr, idxs.as_mut_ptr(), 1, empty.as_ptr());
                                sys::LLVMBuildStore(builder.raw, vv, ep);
                            }
                            std::ptr::null_mut()
                        }
                        InstKind::MakeEnum { enum_id, variant_idx, fields } => {
                            let ed = &enums[enum_id.0 as usize];
                            let lay = layouts.layout_of_all(ed.ty_id, types, structs, enums);
                            let ety = enum_tys[enum_id.0 as usize];
                            if lay.enum_payload_size == 0 {
                                let tag_ty = if lay.enum_tag_size <= 1 { i8_ty } else { i32_ty };
                                sys::LLVMConstInt(tag_ty, *variant_idx as u64, 0)
                            } else {
                                let tmp = entry_alloca(ety);
                                sys::LLVMSetAlignment(tmp, lay.align.max(1) as u32);
                                sys::LLVMBuildStore(builder.raw, sys::LLVMConstNull(ety), tmp);
                                let tag_ty = if lay.enum_tag_size <= 1 { i8_ty } else { i32_ty };
                                sys::LLVMBuildStore(builder.raw, sys::LLVMConstInt(tag_ty, *variant_idx as u64, 0), tmp);
                                let vd = &ed.variants[*variant_idx as usize];
                                let mut off = lay.enum_payload_offset;
                                for (fi, &fv) in fields.iter().enumerate() {
                                    let f_ty = vd.fields[fi];
                                    let fl = layouts.layout_of_all(f_ty, types, structs, enums);
                                    off = align_up(off, fl.align);
                                    let vv = vals[fv.0 as usize];
                                    if !vv.is_null() {
                                        let mut idxs = [sys::LLVMConstInt(i64_ty, off, 0)];
                                        let fp = sys::LLVMBuildGEP2(builder.raw, i8_ty, tmp, idxs.as_mut_ptr(), 1, empty.as_ptr());
                                        sys::LLVMBuildStore(builder.raw, vv, fp);
                                    }
                                    off += fl.size;
                                }
                                sys::LLVMBuildLoad2(builder.raw, ety, tmp, empty.as_ptr())
                            }
                        }
                        InstKind::ExtractEnumTag { val, enum_id } => {
                            let ed = &enums[enum_id.0 as usize];
                            let lay = layouts.layout_of_all(ed.ty_id, types, structs, enums);
                            let tag_ty = if lay.enum_tag_size <= 1 { i8_ty } else { i32_ty };
                            let raw_tag = if lay.enum_payload_size == 0 {
                                vals[val.0 as usize]
                            } else {
                                let ety = enum_tys[enum_id.0 as usize];
                                let tmp = entry_alloca(ety);
                                sys::LLVMBuildStore(builder.raw, vals[val.0 as usize], tmp);
                                sys::LLVMBuildLoad2(builder.raw, tag_ty, tmp, empty.as_ptr())
                            };
                            if lay.enum_tag_size <= 1 {
                                sys::LLVMBuildZExt(builder.raw, raw_tag, i32_ty, empty.as_ptr())
                            } else {
                                raw_tag
                            }
                        }
                        InstKind::ExtractEnumField { val, enum_id, variant_idx, field_idx } => {
                            let ed = &enums[enum_id.0 as usize];
                            let lay = layouts.layout_of_all(ed.ty_id, types, structs, enums);
                            let ety = enum_tys[enum_id.0 as usize];
                            let tmp = entry_alloca(ety);
                            sys::LLVMBuildStore(builder.raw, vals[val.0 as usize], tmp);
                            let vd = &ed.variants[*variant_idx as usize];
                            let mut off = lay.enum_payload_offset;
                            for fi in 0..*field_idx {
                                let fl = layouts.layout_of_all(vd.fields[fi], types, structs, enums);
                                off = align_up(off, fl.align) + fl.size;
                            }
                            let target_ty = vd.fields[*field_idx];
                            if matches!(types.kind(target_ty), TypeKind::Unit | TypeKind::Never) {
                                std::ptr::null_mut()
                            } else {
                                let fl = layouts.layout_of_all(target_ty, types, structs, enums);
                                off = align_up(off, fl.align);
                                let mut idxs = [sys::LLVMConstInt(i64_ty, off, 0)];
                                let fp = sys::LLVMBuildGEP2(builder.raw, i8_ty, tmp, idxs.as_mut_ptr(), 1, empty.as_ptr());
                                let lty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, target_ty);
                                if fl.size == 0 {
                                    sys::LLVMConstNull(lty)
                                } else {
                                    sys::LLVMBuildLoad2(builder.raw, lty, fp, empty.as_ptr())
                                }
                            }
                        }
                        InstKind::EnumTagAtPtr { ptr, enum_id } => {
                            let ed = &enums[enum_id.0 as usize];
                            let lay = layouts.layout_of_all(ed.ty_id, types, structs, enums);
                            let tag_ty = if lay.enum_tag_size <= 1 { i8_ty } else { i32_ty };
                            let raw_tag = sys::LLVMBuildLoad2(builder.raw, tag_ty, vals[ptr.0 as usize], empty.as_ptr());
                            if lay.enum_tag_size <= 1 {
                                sys::LLVMBuildZExt(builder.raw, raw_tag, i32_ty, empty.as_ptr())
                            } else {
                                raw_tag
                            }
                        }
                        InstKind::EnumFieldAddr { ptr, enum_id, variant_idx, field_idx } => {
                            let ed = &enums[enum_id.0 as usize];
                            let lay = layouts.layout_of_all(ed.ty_id, types, structs, enums);
                            let vd = &ed.variants[*variant_idx as usize];
                            let mut off = lay.enum_payload_offset;
                            for fi in 0..*field_idx {
                                let fl = layouts.layout_of_all(vd.fields[fi], types, structs, enums);
                                off = align_up(off, fl.align) + fl.size;
                            }
                            let target_ty = vd.fields[*field_idx];
                            let fl = layouts.layout_of_all(target_ty, types, structs, enums);
                            off = align_up(off, fl.align);
                            let mut idxs = [sys::LLVMConstInt(i64_ty, off, 0)];
                            sys::LLVMBuildGEP2(builder.raw, i8_ty, vals[ptr.0 as usize], idxs.as_mut_ptr(), 1, empty.as_ptr())
                        }
                        InstKind::Print { args, newline } => {
                            let (pf, pfty) = ensure_printf();
                            let i32_ty = sys::LLVMInt32TypeInContext(ctx.raw);
                            let f64_ty = sys::LLVMDoubleTypeInContext(ctx.raw);
                            let mut fmt = String::new();
                            let mut c_args: Vec<sys::LLVMValueRef> = Vec::with_capacity(args.len() + 1);
                            c_args.push(std::ptr::null_mut()); // placeholder for fmt ptr
                            for (idx, &av) in args.iter().enumerate() {
                                if idx > 0 {
                                    fmt.push(' ');
                                }
                                let aty = f.insts[av.0 as usize].ty;
                                let v = vals[av.0 as usize];
                                match types.kind(aty) {
                                    TypeKind::RawPtr { inner, .. } if matches!(types.kind(*inner), TypeKind::U8) => {
                                        fmt.push_str("%s");
                                        c_args.push(v);
                                    }
                                    TypeKind::Bool => {
                                        fmt.push_str("%s");
                                        let t_s = make_cstr(b"true");
                                        let f_s = make_cstr(b"false");
                                        c_args.push(sys::LLVMBuildSelect(builder.raw, v, t_s, f_s, empty.as_ptr()));
                                    }
                                    TypeKind::I8 | TypeKind::I16 => {
                                        fmt.push_str("%d");
                                        c_args.push(sys::LLVMBuildSExt(builder.raw, v, i32_ty, empty.as_ptr()));
                                    }
                                    TypeKind::I32 => {
                                        fmt.push_str("%d");
                                        c_args.push(v);
                                    }
                                    TypeKind::I64 | TypeKind::ISize => {
                                        fmt.push_str("%lld");
                                        c_args.push(v);
                                    }
                                    TypeKind::U8 | TypeKind::U16 => {
                                        fmt.push_str("%u");
                                        c_args.push(sys::LLVMBuildZExt(builder.raw, v, i32_ty, empty.as_ptr()));
                                    }
                                    TypeKind::U32 | TypeKind::Char => {
                                        fmt.push_str("%u");
                                        c_args.push(v);
                                    }
                                    TypeKind::U64 | TypeKind::USize => {
                                        fmt.push_str("%llu");
                                        c_args.push(v);
                                    }
                                    TypeKind::F32 => {
                                        fmt.push_str("%g");
                                        c_args.push(sys::LLVMBuildFPExt(builder.raw, v, f64_ty, empty.as_ptr()));
                                    }
                                    TypeKind::F64 => {
                                        fmt.push_str("%g");
                                        c_args.push(v);
                                    }
                                    _ => {
                                        fmt.push_str("%p");
                                        c_args.push(v);
                                    }
                                }
                            }
                            if *newline {
                                fmt.push('\n');
                            }
                            c_args[0] = make_cstr(fmt.as_bytes());
                            sys::LLVMBuildCall2(
                                builder.raw,
                                pfty,
                                pf,
                                c_args.as_mut_ptr(),
                                c_args.len() as u32,
                                empty.as_ptr(),
                            );
                            std::ptr::null_mut()
                        }
                        InstKind::MakeStruct(sid, fields) => {
                            let st_ty = struct_tys[sid.0 as usize];
                            let mut agg = sys::LLVMConstNull(st_ty);
                            for (log_idx, &fv) in fields.iter().enumerate() {
                                let vv = vals[fv.0 as usize];
                                if !vv.is_null() {
                                    let phys = l2p[sid.0 as usize][log_idx];
                                    agg = sys::LLVMBuildInsertValue(
                                        builder.raw,
                                        agg,
                                        vv,
                                        phys,
                                        empty.as_ptr(),
                                    );
                                }
                            }
                            agg
                        }
                        InstKind::ExtractField(base, sid, log_idx) => {
                            if matches!(types.kind(inst.ty), TypeKind::Unit | TypeKind::Never) {
                                std::ptr::null_mut()
                            } else {
                                let phys = l2p[sid.0 as usize][*log_idx];
                                sys::LLVMBuildExtractValue(builder.raw, vals[base.0 as usize], phys, empty.as_ptr())
                            }
                        }
                        InstKind::Add(a, b, mode) | InstKind::Sub(a, b, mode) | InstKind::Mul(a, b, mode) => {
                            let lv = vals[a.0 as usize];
                            let rv = vals[b.0 as usize];
                            let signed = types.is_signed_int(inst.ty);
                            if *mode == OverflowMode::Wrap {
                                match &inst.kind {
                                    InstKind::Add(..) => sys::LLVMBuildAdd(builder.raw, lv, rv, empty.as_ptr()),
                                    InstKind::Sub(..) => sys::LLVMBuildSub(builder.raw, lv, rv, empty.as_ptr()),
                                    InstKind::Mul(..) => sys::LLVMBuildMul(builder.raw, lv, rv, empty.as_ptr()),
                                    _ => unreachable!(),
                                }
                            } else {
                                // Checked overflow via verified LLVM 23 `*.with.overflow` intrinsic!
                                let intr_name: &[u8] = match (&inst.kind, signed) {
                                    (InstKind::Add(..), true) => b"llvm.sadd.with.overflow",
                                    (InstKind::Add(..), false) => b"llvm.uadd.with.overflow",
                                    (InstKind::Sub(..), true) => b"llvm.ssub.with.overflow",
                                    (InstKind::Sub(..), false) => b"llvm.usub.with.overflow",
                                    (InstKind::Mul(..), true) => b"llvm.smul.with.overflow",
                                    (InstKind::Mul(..), false) => b"llvm.umul.with.overflow",
                                    _ => unreachable!(),
                                };
                                let intr_id = sys::LLVMLookupIntrinsicID(intr_name.as_ptr() as *const _, intr_name.len());
                                let mut overload = [ty];
                                let decl = sys::LLVMGetIntrinsicDeclaration(module.raw, intr_id, overload.as_mut_ptr(), 1);
                                let mut pair_els = [ty, sys::LLVMInt1TypeInContext(ctx.raw)];
                                let pair_ty = sys::LLVMStructTypeInContext(ctx.raw, pair_els.as_mut_ptr(), 2, 0);
                                let mut fparams = [ty, ty];
                                let fty = sys::LLVMFunctionType(pair_ty, fparams.as_mut_ptr(), 2, 0);
                                let mut cargs = [lv, rv];
                                let pair = sys::LLVMBuildCall2(builder.raw, fty, decl, cargs.as_mut_ptr(), 2, empty.as_ptr());
                                let res = sys::LLVMBuildExtractValue(builder.raw, pair, 0, empty.as_ptr());
                                let ovf = sys::LLVMBuildExtractValue(builder.raw, pair, 1, empty.as_ptr());
                                let trap_bb = sys::LLVMAppendBasicBlockInContext(ctx.raw, fn_val, b"ovf_trap\0".as_ptr() as *const _);
                                let ok_bb = sys::LLVMAppendBasicBlockInContext(ctx.raw, fn_val, b"ovf_ok\0".as_ptr() as *const _);
                                sys::LLVMBuildCondBr(builder.raw, ovf, trap_bb, ok_bb);
                                sys::LLVMPositionBuilderAtEnd(builder.raw, trap_bb);
                                sys::LLVMBuildCall2(builder.raw, trap_ty, trap_fn, std::ptr::null_mut(), 0, empty.as_ptr());
                                sys::LLVMBuildUnreachable(builder.raw);
                                sys::LLVMPositionBuilderAtEnd(builder.raw, ok_bb);
                                res
                            }
                        }
                        InstKind::SDiv(a, b) | InstKind::SRem(a, b) => {
                            let lv = vals[a.0 as usize];
                            let rv = vals[b.0 as usize];
                            // Guard INT_MIN / -1 and INT_MIN % -1 against LLVM UB/SIGFPE:
                            // replacing divisor with 1 yields INT_MIN for sdiv and 0 for srem.
                            let bits = artha_ir::int_bits(types.kind(inst.ty));
                            let min_bits: u64 = if bits > 0 { 1u64 << (bits - 1) } else { 0 };
                            let neg1_bits: u64 = if bits > 0 && bits < 64 {
                                (1u64 << bits) - 1
                            } else {
                                u64::MAX
                            };
                            let min_c = sys::LLVMConstInt(ty, min_bits, 0);
                            let neg1_c = sys::LLVMConstInt(ty, neg1_bits, 0);
                            let one_c = sys::LLVMConstInt(ty, 1, 0);
                            let is_min = sys::LLVMBuildICmp(builder.raw, sys::LLVMIntEQ, lv, min_c, empty.as_ptr());
                            let is_neg1 = sys::LLVMBuildICmp(builder.raw, sys::LLVMIntEQ, rv, neg1_c, empty.as_ptr());
                            let is_ovf = sys::LLVMBuildAnd(builder.raw, is_min, is_neg1, empty.as_ptr());
                            let safe_rv = sys::LLVMBuildSelect(builder.raw, is_ovf, one_c, rv, empty.as_ptr());
                            if matches!(inst.kind, InstKind::SDiv(..)) {
                                sys::LLVMBuildSDiv(builder.raw, lv, safe_rv, empty.as_ptr())
                            } else {
                                sys::LLVMBuildSRem(builder.raw, lv, safe_rv, empty.as_ptr())
                            }
                        }
                        InstKind::UDiv(a, b) => sys::LLVMBuildUDiv(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::URem(a, b) => sys::LLVMBuildURem(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::BitAnd(a, b) => sys::LLVMBuildAnd(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::BitOr(a, b) => sys::LLVMBuildOr(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::BitXor(a, b) => sys::LLVMBuildXor(builder.raw, vals[a.0 as usize], vals[b.0 as usize], empty.as_ptr()),
                        InstKind::Shl(a, b, mode) | InstKind::LShr(a, b, mode) | InstKind::AShr(a, b, mode) => {
                            let lv = vals[a.0 as usize];
                            let mut rv = vals[b.0 as usize];
                            let bits = artha_ir::int_bits(types.kind(inst.ty)) as u64;
                            if *mode == OverflowMode::Trap {
                                let lim = sys::LLVMConstInt(ty, bits, 0);
                                let bad = sys::LLVMBuildICmp(builder.raw, sys::LLVMIntUGE, rv, lim, empty.as_ptr());
                                let trap_bb = sys::LLVMAppendBasicBlockInContext(ctx.raw, fn_val, b"sh_trap\0".as_ptr() as *const _);
                                let ok_bb = sys::LLVMAppendBasicBlockInContext(ctx.raw, fn_val, b"sh_ok\0".as_ptr() as *const _);
                                sys::LLVMBuildCondBr(builder.raw, bad, trap_bb, ok_bb);
                                sys::LLVMPositionBuilderAtEnd(builder.raw, trap_bb);
                                sys::LLVMBuildCall2(builder.raw, trap_ty, trap_fn, std::ptr::null_mut(), 0, empty.as_ptr());
                                sys::LLVMBuildUnreachable(builder.raw);
                                sys::LLVMPositionBuilderAtEnd(builder.raw, ok_bb);
                            } else {
                                let mask = sys::LLVMConstInt(ty, bits - 1, 0);
                                rv = sys::LLVMBuildAnd(builder.raw, rv, mask, empty.as_ptr());
                            }
                            match &inst.kind {
                                InstKind::Shl(..) => sys::LLVMBuildShl(builder.raw, lv, rv, empty.as_ptr()),
                                InstKind::LShr(..) => sys::LLVMBuildLShr(builder.raw, lv, rv, empty.as_ptr()),
                                InstKind::AShr(..) => sys::LLVMBuildAShr(builder.raw, lv, rv, empty.as_ptr()),
                                _ => unreachable!(),
                            }
                        }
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
                        InstKind::FloatToInt(a, signed) => {
                            // Saturating float-to-int via LLVM 23 intrinsics (no UB on NaN/overflow!).
                            let intr_name: &[u8] = if *signed {
                                b"llvm.fptosi.sat"
                            } else {
                                b"llvm.fptoui.sat"
                            };
                            let src_ty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, f.insts[a.0 as usize].ty);
                            let intr_id = sys::LLVMLookupIntrinsicID(intr_name.as_ptr() as *const _, intr_name.len());
                            let mut overload = [ty, src_ty];
                            let decl = sys::LLVMGetIntrinsicDeclaration(module.raw, intr_id, overload.as_mut_ptr(), 2);
                            let mut fparams = [src_ty];
                            let fty = sys::LLVMFunctionType(ty, fparams.as_mut_ptr(), 1, 0);
                            let mut cargs = [vals[a.0 as usize]];
                            sys::LLVMBuildCall2(builder.raw, fty, decl, cargs.as_mut_ptr(), 1, empty.as_ptr())
                        }
                        InstKind::FloatCast(a) => {
                            if matches!(types.kind(inst.ty), TypeKind::F32) {
                                sys::LLVMBuildFPTrunc(builder.raw, vals[a.0 as usize], ty, empty.as_ptr())
                            } else {
                                sys::LLVMBuildFPExt(builder.raw, vals[a.0 as usize], ty, empty.as_ptr())
                            }
                        }
                        InstKind::FnAddr(callee) => {
                            fn_vals[callee].0
                        }
                        InstKind::Call(callee, args) => {
                            let (cval, cty, cabi) = fn_vals[callee].clone();
                            let mut llvm_args: Vec<sys::LLVMValueRef> = Vec::new();
                            let mut call_attrs: Vec<(u32, sys::LLVMAttributeRef)> = Vec::new();
                            let sret_slot = if cabi.ret == PassAbi::IndirectSret {
                                let callee_ret_ty = unit.fns.iter().find(|cf| cf.id == *callee).map(|cf| cf.ret).unwrap_or(inst.ty);
                                let sret_lay = layouts.layout_of_all(callee_ret_ty, types, structs, enums);
                                let slot = entry_alloca(ty);
                                sys::LLVMSetAlignment(slot, sret_lay.align.max(1) as u32);
                                llvm_args.push(slot);
                                if sret_kind != 0 {
                                    call_attrs.push((1, sys::LLVMCreateTypeAttribute(ctx.raw, sret_kind, ty)));
                                }
                                if align_kind != 0 {
                                    call_attrs.push((1, sys::LLVMCreateEnumAttribute(ctx.raw, align_kind, sret_lay.align.max(1))));
                                }
                                Some(slot)
                            } else {
                                None
                            };

                            for (ai, &av) in args.iter().enumerate() {
                                let a_val = vals[av.0 as usize];
                                let a_ty = f.insts[av.0 as usize].ty;
                                match &cabi.args[ai] {
                                    PassAbi::Ignore => {}
                                    PassAbi::Direct(DirectKind::Scalar) => llvm_args.push(a_val),
                                    PassAbi::IndirectByVal => {
                                        let lay = layouts.layout_of_all(a_ty, types, structs, enums);
                                        let st_ty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, a_ty);
                                        let tmp = entry_alloca(st_ty);
                                        sys::LLVMSetAlignment(tmp, lay.align.max(1) as u32);
                                        sys::LLVMBuildStore(builder.raw, a_val, tmp);
                                        llvm_args.push(tmp);
                                        if byval_kind != 0 {
                                            call_attrs.push((
                                                llvm_args.len() as u32,
                                                sys::LLVMCreateTypeAttribute(ctx.raw, byval_kind, st_ty),
                                            ));
                                        }
                                        if align_kind != 0 {
                                            call_attrs.push((
                                                llvm_args.len() as u32,
                                                sys::LLVMCreateEnumAttribute(ctx.raw, align_kind, lay.align.max(1)),
                                            ));
                                        }
                                    }
                                    PassAbi::IndirectPtr => {
                                        // Caller allocates a fresh aligned copy so callee mutations
                                        // never affect the caller's original value (Win64 ABI rule).
                                        let lay = layouts.layout_of_all(a_ty, types, structs, enums);
                                        let st_ty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, a_ty);
                                        let tmp = entry_alloca(st_ty);
                                        sys::LLVMSetAlignment(tmp, lay.align.max(1) as u32);
                                        sys::LLVMBuildStore(builder.raw, a_val, tmp);
                                        llvm_args.push(tmp);
                                        if align_kind != 0 {
                                            call_attrs.push((
                                                llvm_args.len() as u32,
                                                sys::LLVMCreateEnumAttribute(ctx.raw, align_kind, lay.align.max(1)),
                                            ));
                                        }
                                    }
                                    PassAbi::Direct(DirectKind::One(eb)) => {
                                        let eb_ty = llvm_eightbyte_ty(ctx.raw, *eb);
                                        let tmp = entry_alloca(eb_ty);
                                        sys::LLVMBuildStore(builder.raw, sys::LLVMConstNull(eb_ty), tmp);
                                        sys::LLVMBuildStore(builder.raw, a_val, tmp);
                                        llvm_args.push(sys::LLVMBuildLoad2(builder.raw, eb_ty, tmp, empty.as_ptr()));
                                    }
                                    PassAbi::Direct(DirectKind::Two(e0, e1)) => {
                                        let mut pair_els = [llvm_eightbyte_ty(ctx.raw, *e0), llvm_eightbyte_ty(ctx.raw, *e1)];
                                        let pair_ty = sys::LLVMStructTypeInContext(ctx.raw, pair_els.as_mut_ptr(), 2, 0);
                                        let tmp = entry_alloca(pair_ty);
                                        sys::LLVMBuildStore(builder.raw, sys::LLVMConstNull(pair_ty), tmp);
                                        sys::LLVMBuildStore(builder.raw, a_val, tmp);
                                        let p0 = sys::LLVMBuildStructGEP2(builder.raw, pair_ty, tmp, 0, empty.as_ptr());
                                        let p1 = sys::LLVMBuildStructGEP2(builder.raw, pair_ty, tmp, 1, empty.as_ptr());
                                        llvm_args.push(sys::LLVMBuildLoad2(builder.raw, pair_els[0], p0, empty.as_ptr()));
                                        llvm_args.push(sys::LLVMBuildLoad2(builder.raw, pair_els[1], p1, empty.as_ptr()));
                                    }
                                    PassAbi::IndirectSret => unreachable!(),
                                }
                            }

                            let call_res = sys::LLVMBuildCall2(
                                builder.raw,
                                cty,
                                cval,
                                llvm_args.as_mut_ptr(),
                                llvm_args.len() as u32,
                                empty.as_ptr(),
                            );
                            for (idx, attr) in call_attrs {
                                sys::LLVMAddCallSiteAttribute(call_res, idx, attr);
                            }
                            if let Some(slot) = sret_slot {
                                sys::LLVMBuildLoad2(builder.raw, ty, slot, empty.as_ptr())
                            } else {
                                match &cabi.ret {
                                    PassAbi::Ignore | PassAbi::Direct(DirectKind::Scalar) => call_res,
                                    PassAbi::Direct(DirectKind::One(eb)) => {
                                        let eb_ty = llvm_eightbyte_ty(ctx.raw, *eb);
                                        let tmp = entry_alloca(eb_ty);
                                        sys::LLVMBuildStore(builder.raw, call_res, tmp);
                                        sys::LLVMBuildLoad2(builder.raw, ty, tmp, empty.as_ptr())
                                    }
                                    PassAbi::Direct(DirectKind::Two(e0, e1)) => {
                                        let mut pair_els = [llvm_eightbyte_ty(ctx.raw, *e0), llvm_eightbyte_ty(ctx.raw, *e1)];
                                        let pair_ty = sys::LLVMStructTypeInContext(ctx.raw, pair_els.as_mut_ptr(), 2, 0);
                                        let tmp = entry_alloca(pair_ty);
                                        sys::LLVMBuildStore(builder.raw, call_res, tmp);
                                        sys::LLVMBuildLoad2(builder.raw, ty, tmp, empty.as_ptr())
                                    }
                                    PassAbi::IndirectByVal | PassAbi::IndirectPtr | PassAbi::IndirectSret => unreachable!(),
                                }
                            }
                        }
                    };
                    vals[vid.0 as usize] = v;
                }

                match b.term {
                    Terminator::Jump(t) => {
                        sys::LLVMBuildBr(builder.raw, bbs[t.0 as usize]);
                    }
                    Terminator::Branch { cond, then_bb, else_bb } => {
                        sys::LLVMBuildCondBr(builder.raw, vals[cond.0 as usize], bbs[then_bb.0 as usize], bbs[else_bb.0 as usize]);
                    }
                    Terminator::Return(Some(v)) => {
                        let rv = vals[v.0 as usize];
                        match &abi.ret {
                            PassAbi::Ignore => {
                                if is_void_main {
                                    sys::LLVMBuildRet(builder.raw, sys::LLVMConstInt(i32_ty, 0, 0));
                                } else {
                                    sys::LLVMBuildRetVoid(builder.raw);
                                }
                            }
                            PassAbi::Direct(DirectKind::Scalar) => {
                                sys::LLVMBuildRet(builder.raw, rv);
                            }
                            PassAbi::IndirectSret => {
                                let sret_ptr = sys::LLVMGetParam(fn_val, 0);
                                let lay = layouts.layout_of_all(f.ret, types, structs, enums);
                                let st_ty = llvm_type(ctx.raw, types, &struct_tys, &enum_tys, ptr_width, f.ret);
                                let tmp = entry_alloca(st_ty);
                                sys::LLVMSetAlignment(tmp, lay.align.max(1) as u32);
                                sys::LLVMBuildStore(builder.raw, rv, tmp);
                                let sz = sys::LLVMConstInt(i64_ty, lay.size, 0);
                                sys::LLVMBuildMemCpy(builder.raw, sret_ptr, lay.align.max(1) as u32, tmp, lay.align.max(1) as u32, sz);
                                sys::LLVMBuildRetVoid(builder.raw);
                            }
                            PassAbi::Direct(DirectKind::One(eb)) => {
                                let eb_ty = llvm_eightbyte_ty(ctx.raw, *eb);
                                let tmp = entry_alloca(eb_ty);
                                sys::LLVMBuildStore(builder.raw, sys::LLVMConstNull(eb_ty), tmp);
                                sys::LLVMBuildStore(builder.raw, rv, tmp);
                                let coerced = sys::LLVMBuildLoad2(builder.raw, eb_ty, tmp, empty.as_ptr());
                                sys::LLVMBuildRet(builder.raw, coerced);
                            }
                            PassAbi::Direct(DirectKind::Two(e0, e1)) => {
                                let mut pair_els = [llvm_eightbyte_ty(ctx.raw, *e0), llvm_eightbyte_ty(ctx.raw, *e1)];
                                let pair_ty = sys::LLVMStructTypeInContext(ctx.raw, pair_els.as_mut_ptr(), 2, 0);
                                let tmp = entry_alloca(pair_ty);
                                sys::LLVMBuildStore(builder.raw, sys::LLVMConstNull(pair_ty), tmp);
                                sys::LLVMBuildStore(builder.raw, rv, tmp);
                                let coerced = sys::LLVMBuildLoad2(builder.raw, pair_ty, tmp, empty.as_ptr());
                                sys::LLVMBuildRet(builder.raw, coerced);
                            }
                            PassAbi::IndirectByVal | PassAbi::IndirectPtr => unreachable!(),
                        }
                    }
                    Terminator::Return(None) => {
                        if is_void_main {
                            sys::LLVMBuildRet(builder.raw, sys::LLVMConstInt(i32_ty, 0, 0));
                        } else {
                            sys::LLVMBuildRetVoid(builder.raw);
                        }
                    }
                    Terminator::Trap => {
                        sys::LLVMBuildCall2(builder.raw, trap_ty, trap_fn, std::ptr::null_mut(), 0, empty.as_ptr());
                        sys::LLVMBuildUnreachable(builder.raw);
                    }
                    Terminator::Unreachable => {
                        sys::LLVMBuildUnreachable(builder.raw);
                    }
                }
            }
        }
    }
    Ok(())
}

impl LlvmBackend {
    pub fn compile_unit_cgus(
        &self,
        unit: &AirModule,
        types: &TypeInterner,
        structs: &[StructDef],
        enums: &[EnumDef],
        target: &TargetSpec,
        opt: OptLevel,
        cgu_count: usize,
        verify_ir: bool,
        emit_ir_text: bool,
    ) -> Result<(Vec<Vec<u8>>, Option<String>), CodegenError> {
        self.compile_unit_cgus_with_sanitize(
            unit,
            types,
            structs,
            enums,
            target,
            opt,
            cgu_count,
            verify_ir,
            emit_ir_text,
            SanitizeFlags::default(),
        )
    }

    pub fn compile_unit_cgus_with_sanitize(
        &self,
        unit: &AirModule,
        types: &TypeInterner,
        structs: &[StructDef],
        enums: &[EnumDef],
        target: &TargetSpec,
        opt: OptLevel,
        cgu_count: usize,
        verify_ir: bool,
        emit_ir_text: bool,
        sanitize: SanitizeFlags,
    ) -> Result<(Vec<Vec<u8>>, Option<String>), CodegenError> {
        let mut hits = 0usize;
        let mut misses = 0usize;
        self.compile_unit_cgus_cached(
            unit,
            types,
            structs,
            enums,
            target,
            opt,
            cgu_count,
            verify_ir,
            emit_ir_text,
            sanitize,
            |_, _| None,
            |_, _, _| {},
            &mut hits,
            &mut misses,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn compile_unit_cgus_cached(
        &self,
        unit: &AirModule,
        types: &TypeInterner,
        structs: &[StructDef],
        enums: &[EnumDef],
        target: &TargetSpec,
        opt: OptLevel,
        cgu_count: usize,
        verify_ir: bool,
        emit_ir_text: bool,
        sanitize: SanitizeFlags,
        cache_get: impl Fn(&std::ops::Range<usize>, &std::collections::HashSet<FuncId>) -> Option<Vec<u8>>
            + Sync,
        cache_put: impl Fn(&std::ops::Range<usize>, &std::collections::HashSet<FuncId>, &[u8]) + Sync,
        cache_hits: &mut usize,
        cache_misses: &mut usize,
    ) -> Result<(Vec<Vec<u8>>, Option<String>), CodegenError> {
        if sanitize.address && sanitize.thread {
            return Err(CodegenError::new(
                "cannot combine --sanitize=address and --sanitize=thread (incompatible shadow memory)",
            ));
        }
        abi::validate_target_for_codegen(target, sanitize)?;
        let n_fns = unit.fns.len();
        let n_def = unit.fns.iter().filter(|f| !f.is_extern_c).count();
        let total_insts = unit.total_insts();
        let k = if cgu_count == 0 {
            if emit_ir_text || n_def < 32 || total_insts < 4000 {
                1
            } else {
                let cpus = std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1)
                    .clamp(1, 12);
                cpus.min((n_def + 15) / 16)
                    .min((total_insts + 3999) / 4000)
                    .max(1)
            }
        } else {
            cgu_count.max(1).min(n_def.max(1))
        };

        let compile_slice = |cgu_idx: usize, range: Option<std::ops::Range<usize>>| -> Result<(Vec<u8>, Option<String>), CodegenError> {
            let t0 = std::time::Instant::now();
            let ctx = sys::LlvmContext::new();
            let mod_name = if k == 1 {
                unit.name.clone()
            } else {
                format!("{}_cgu{cgu_idx}", unit.name)
            };
            let module = sys::LlvmModule::new(&ctx, &mod_name);
            let builder = sys::LlvmBuilder::new(&ctx);
            let cg_level = match opt {
                OptLevel::Dev => sys::LLVMCodeGenLevelNone,
                OptLevel::Lean | OptLevel::ReleaseO2 => sys::LLVMCodeGenLevelDefault,
                OptLevel::ReleaseO3 => sys::LLVMCodeGenLevelAggressive,
            };
            let tm = sys::LlvmTargetMachine::new(
                target.arch,
                &target.triple,
                &target.cpu,
                &target.features,
                cg_level,
                target.pic,
            )
            .map_err(CodegenError::new)?;
            let _data_layout = tm
                .apply_to_module(&module, &target.triple)
                .map_err(CodegenError::new)?;

            let mut local_layouts = LayoutCache::with_pointer_width(target.ptr_bytes());
            let empty_cross = std::collections::HashSet::new();
            lower_module(&ctx, &module, &builder, unit, types, structs, enums, &mut local_layouts, target, range, &empty_cross, sanitize)?;
            let t_lower = t0.elapsed();

            if verify_ir || cfg!(debug_assertions) {
                module.verify().map_err(|e| {
                    CodegenError::new(format!("LLVMVerifyModule failed: {e}\n{}", module.print_ir()))
                })?;
            }
            let t_verify = t0.elapsed();

            let base_passes = match opt {
                OptLevel::Dev => "default<O0>",
                OptLevel::Lean => "function(mem2reg,instcombine,simplifycfg,gvn,dce)",
                OptLevel::ReleaseO2 => "default<O2>",
                OptLevel::ReleaseO3 => "default<O3>",
            };
            let passes_owned = build_pass_pipeline(base_passes, sanitize);
            tm.run_passes(&module, &passes_owned).map_err(CodegenError::new)?;
            let t_passes = t0.elapsed();

            let llvm_ir_text = emit_ir_text.then(|| module.print_ir());
            let bytes = tm.emit_object(&module).map_err(CodegenError::new)?;
            let t_emit = t0.elapsed();

            if std::env::var_os("ARTHA_CG_TIMING").is_some() {
                eprintln!(
                    "[cg cgu={cgu_idx}/{k}] lower={:.1}ms verify={:.1}ms passes={:.1}ms emit={:.1}ms obj={}B",
                    t_lower.as_secs_f64() * 1000.0,
                    (t_verify - t_lower).as_secs_f64() * 1000.0,
                    (t_passes - t_verify).as_secs_f64() * 1000.0,
                    (t_emit - t_passes).as_secs_f64() * 1000.0,
                    bytes.len()
                );
            }
            Ok((bytes, llvm_ir_text))
        };

        if k == 1 {
            let full_range = 0..n_fns;
            let empty_cross = std::collections::HashSet::new();
            if !emit_ir_text {
                if let Some(cached) = cache_get(&full_range, &empty_cross) {
                    *cache_hits += 1;
                    return Ok((vec![cached], None));
                }
            }
            *cache_misses += 1;
            let (bytes, ir) = compile_slice(0, None)?;
            if !emit_ir_text {
                cache_put(&full_range, &empty_cross, &bytes);
            }
            return Ok((vec![bytes], ir));
        }

        // Split defined functions into contiguous ranges to preserve intra-module inlining locality.
        let def_indices: Vec<usize> = unit
            .fns
            .iter()
            .enumerate()
            .filter(|(_, f)| !f.is_extern_c)
            .map(|(i, _)| i)
            .collect();
        let chunk = (def_indices.len() + k - 1) / k;
        let mut fn_owner_cgu: HashMap<FuncId, usize> = HashMap::with_capacity(n_fns);
        let mut ranges: Vec<std::ops::Range<usize>> = Vec::with_capacity(k);
        for (ci, c) in def_indices.chunks(chunk).enumerate() {
            let start = *c.first().unwrap();
            let end = (*c.last().unwrap() + 1).min(n_fns);
            for &idx in c {
                fn_owner_cgu.insert(unit.fns[idx].id, ci);
            }
            ranges.push(start..end);
        }
        let mut cross_cgu_called = std::collections::HashSet::new();
        for (ci, r) in ranges.iter().enumerate() {
            for fn_idx in r.clone() {
                let f = &unit.fns[fn_idx];
                if f.is_extern_c {
                    continue;
                }
                for inst in &f.insts {
                    if let InstKind::Call(callee, _) | InstKind::FnAddr(callee) = inst.kind {
                        if fn_owner_cgu.get(&callee).copied() != Some(ci) {
                            cross_cgu_called.insert(callee);
                        }
                    }
                }
            }
        }
        let cross_ref = &cross_cgu_called;

        let compile_slice_par = |cgu_idx: usize, range: Option<std::ops::Range<usize>>| -> Result<(Vec<u8>, Option<String>), CodegenError> {
            let t0 = std::time::Instant::now();
            let ctx = sys::LlvmContext::new();
            let mod_name = format!("{}_cgu{cgu_idx}", unit.name);
            let module = sys::LlvmModule::new(&ctx, &mod_name);
            let builder = sys::LlvmBuilder::new(&ctx);
            let cg_level = match opt {
                OptLevel::Dev => sys::LLVMCodeGenLevelNone,
                OptLevel::Lean | OptLevel::ReleaseO2 => sys::LLVMCodeGenLevelDefault,
                OptLevel::ReleaseO3 => sys::LLVMCodeGenLevelAggressive,
            };
            let tm = sys::LlvmTargetMachine::new(
                target.arch,
                &target.triple,
                &target.cpu,
                &target.features,
                cg_level,
                target.pic,
            )
            .map_err(CodegenError::new)?;
            let _data_layout = tm
                .apply_to_module(&module, &target.triple)
                .map_err(CodegenError::new)?;

            let mut local_layouts = LayoutCache::with_pointer_width(target.ptr_bytes());
            lower_module(&ctx, &module, &builder, unit, types, structs, enums, &mut local_layouts, target, range, cross_ref, sanitize)?;
            let t_lower = t0.elapsed();

            if verify_ir || cfg!(debug_assertions) {
                module.verify().map_err(|e| {
                    CodegenError::new(format!("LLVMVerifyModule failed: {e}\n{}", module.print_ir()))
                })?;
            }
            let t_verify = t0.elapsed();

            let base_passes = match opt {
                OptLevel::Dev => "default<O0>",
                OptLevel::Lean => "function(mem2reg,instcombine,simplifycfg,gvn,dce)",
                OptLevel::ReleaseO2 => "default<O2>",
                OptLevel::ReleaseO3 => "default<O3>",
            };
            let passes_owned = build_pass_pipeline(base_passes, sanitize);
            tm.run_passes(&module, &passes_owned).map_err(CodegenError::new)?;
            let t_passes = t0.elapsed();

            let llvm_ir_text = emit_ir_text.then(|| module.print_ir());
            let bytes = tm.emit_object(&module).map_err(CodegenError::new)?;
            let t_emit = t0.elapsed();

            if std::env::var_os("ARTHA_CG_TIMING").is_some() {
                eprintln!(
                    "[cg cgu={cgu_idx}/{k}] lower={:.1}ms verify={:.1}ms passes={:.1}ms emit={:.1}ms obj={}B",
                    t_lower.as_secs_f64() * 1000.0,
                    (t_verify - t_lower).as_secs_f64() * 1000.0,
                    (t_passes - t_verify).as_secs_f64() * 1000.0,
                    (t_emit - t_passes).as_secs_f64() * 1000.0,
                    bytes.len()
                );
            }
            Ok((bytes, llvm_ir_text))
        };

        let cache_get_ref = &cache_get;
        let cache_put_ref = &cache_put;
        let results: Vec<Result<(Vec<u8>, Option<String>, bool), CodegenError>> = std::thread::scope(|s| {
            let handles: Vec<_> = ranges
                .into_iter()
                .enumerate()
                .map(|(ci, r)| {
                    s.spawn(move || {
                        if !emit_ir_text {
                            if let Some(cached) = cache_get_ref(&r, cross_ref) {
                                return Ok((cached, None, true));
                            }
                        }
                        let (bytes, ir) = compile_slice_par(ci, Some(r.clone()))?;
                        if !emit_ir_text {
                            cache_put_ref(&r, cross_ref, &bytes);
                        }
                        Ok((bytes, ir, false))
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err(CodegenError::new("LLVM CGU thread panicked"))))
                .collect()
        });

        let mut objs = Vec::with_capacity(results.len());
        let mut merged_ir = if emit_ir_text { Some(String::new()) } else { None };
        for res in results {
            let (b, ir, hit) = res?;
            if hit {
                *cache_hits += 1;
            } else {
                *cache_misses += 1;
            }
            objs.push(b);
            if let (Some(dst), Some(src)) = (&mut merged_ir, ir) {
                dst.push_str(&src);
            }
        }
        Ok((objs, merged_ir))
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
        structs: &[StructDef],
        enums: &[EnumDef],
        layouts: &mut LayoutCache,
        target: &TargetSpec,
        opt: OptLevel,
        verify_ir: bool,
        emit_ir_text: bool,
    ) -> Result<ObjectArtifact, CodegenError> {
        let _ = layouts;
        let (mut objs, llvm_ir_text) = self.compile_unit_cgus(
            unit, types, structs, enums, target, opt, 1, verify_ir, emit_ir_text,
        )?;
        Ok(ObjectArtifact {
            bytes: objs.pop().unwrap_or_default(),
            format: target.object_format,
            backend_name: self.name(),
            llvm_ir_text,
        })
    }
}

fn build_pass_pipeline(base_passes: &str, sanitize: SanitizeFlags) -> String {
    // Run sanitizer instrumentation before aggressive optimizations so deliberate
    // or latent memory errors are not removed as dead stores before instrumentation.
    let mut parts: Vec<&str> = Vec::new();
    if sanitize.address {
        parts.push("asan");
    }
    if sanitize.thread {
        parts.push("tsan-module");
    }
    parts.push(base_passes);
    parts.join(",")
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

    #[test]
    fn llvm23_smoke_emits_valid_win64_coff_object_format_only() {
        // NOTE: Verifies COFF container emission and machine field (0x8664) ONLY.
        // Does NOT constitute native Windows execution verification (requires windows-latest CI).
        let win = TargetSpec::from_triple("x86_64-pc-windows-msvc").unwrap();
        let obj = LlvmBackend::smoke_test_object(&win).expect("Win64 COFF smoke emit failed");
        assert!(
            win.object_format.validate_for_arch(&obj, win.arch),
            "emitted object failed COFF x86_64 header check (len={})",
            obj.len()
        );
    }
}
