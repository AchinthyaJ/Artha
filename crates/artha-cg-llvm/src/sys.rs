//! Isolated raw `extern "C"` bindings to the LLVM C API (`libLLVM-23.so` on Linux).

#![allow(non_camel_case_types, non_upper_case_globals, dead_code, unsafe_code)]

use artha_ir::TargetArch;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_uint, c_ulonglong};
use std::ptr;
use std::slice;
use std::sync::{Once, OnceLock};

pub type LLVMBool = c_int;

#[repr(C)]
pub struct LLVMOpaqueContext(u8);
pub type LLVMContextRef = *mut LLVMOpaqueContext;

#[repr(C)]
pub struct LLVMOpaqueModule(u8);
pub type LLVMModuleRef = *mut LLVMOpaqueModule;

#[repr(C)]
pub struct LLVMOpaqueBuilder(u8);
pub type LLVMBuilderRef = *mut LLVMOpaqueBuilder;

#[repr(C)]
pub struct LLVMOpaqueType(u8);
pub type LLVMTypeRef = *mut LLVMOpaqueType;

#[repr(C)]
pub struct LLVMOpaqueValue(u8);
pub type LLVMValueRef = *mut LLVMOpaqueValue;

#[repr(C)]
pub struct LLVMOpaqueBasicBlock(u8);
pub type LLVMBasicBlockRef = *mut LLVMOpaqueBasicBlock;

#[repr(C)]
pub struct LLVMOpaqueTarget(u8);
pub type LLVMTargetRef = *mut LLVMOpaqueTarget;

#[repr(C)]
pub struct LLVMOpaqueTargetMachine(u8);
pub type LLVMTargetMachineRef = *mut LLVMOpaqueTargetMachine;

#[repr(C)]
pub struct LLVMOpaqueTargetData(u8);
pub type LLVMTargetDataRef = *mut LLVMOpaqueTargetData;

#[repr(C)]
pub struct LLVMOpaquePassBuilderOptions(u8);
pub type LLVMPassBuilderOptionsRef = *mut LLVMOpaquePassBuilderOptions;

#[repr(C)]
pub struct LLVMOpaqueError(u8);
pub type LLVMErrorRef = *mut LLVMOpaqueError;

#[repr(C)]
pub struct LLVMOpaqueMemoryBuffer(u8);
pub type LLVMMemoryBufferRef = *mut LLVMOpaqueMemoryBuffer;

#[repr(C)]
pub struct LLVMOpaqueAttributeRef(u8);
pub type LLVMAttributeRef = *mut LLVMOpaqueAttributeRef;

pub const LLVMVerifierFailureAction_ReturnStatus: c_int = 2;
pub const LLVMCodeGenLevelNone: c_int = 0;
pub const LLVMCodeGenLevelLess: c_int = 1;
pub const LLVMCodeGenLevelDefault: c_int = 2;
pub const LLVMCodeGenLevelAggressive: c_int = 3;
pub const LLVMRelocDefault: c_int = 0;
pub const LLVMRelocPIC: c_int = 2;
pub const LLVMCodeModelDefault: c_int = 0;
pub const LLVMObjectFile: c_int = 1;
pub const LLVMAttributeFunctionIndex: c_uint = u32::MAX;
pub const LLVMAttributeReturnIndex: c_uint = 0;
pub const LLVMExternalLinkage: c_int = 0;
pub const LLVMInternalLinkage: c_int = 8;

// LLVMIntPredicate (verified from /usr/include/llvm-c/Core.h)
pub const LLVMIntEQ: c_int = 32;
pub const LLVMIntNE: c_int = 33;
pub const LLVMIntUGT: c_int = 34;
pub const LLVMIntUGE: c_int = 35;
pub const LLVMIntULT: c_int = 36;
pub const LLVMIntULE: c_int = 37;
pub const LLVMIntSGT: c_int = 38;
pub const LLVMIntSGE: c_int = 39;
pub const LLVMIntSLT: c_int = 40;
pub const LLVMIntSLE: c_int = 41;

// LLVMRealPredicate (verified from /usr/include/llvm-c/Core.h)
pub const LLVMRealOEQ: c_int = 1;
pub const LLVMRealOGT: c_int = 2;
pub const LLVMRealOGE: c_int = 3;
pub const LLVMRealOLT: c_int = 4;
pub const LLVMRealOLE: c_int = 5;
pub const LLVMRealUNE: c_int = 14;

extern "C" {
    pub fn LLVMGetVersion(major: *mut c_uint, minor: *mut c_uint, patch: *mut c_uint);
    pub fn LLVMContextCreate() -> LLVMContextRef;
    pub fn LLVMContextDispose(c: LLVMContextRef);

    pub fn LLVMModuleCreateWithNameInContext(
        module_id: *const c_char,
        c: LLVMContextRef,
    ) -> LLVMModuleRef;
    pub fn LLVMDisposeModule(m: LLVMModuleRef);
    pub fn LLVMSetTarget(m: LLVMModuleRef, triple: *const c_char);
    pub fn LLVMSetDataLayout(m: LLVMModuleRef, data_layout_str: *const c_char);
    pub fn LLVMPrintModuleToString(m: LLVMModuleRef) -> *mut c_char;
    pub fn LLVMDisposeMessage(message: *mut c_char);

    pub fn LLVMCreateBuilderInContext(c: LLVMContextRef) -> LLVMBuilderRef;
    pub fn LLVMDisposeBuilder(builder: LLVMBuilderRef);
    pub fn LLVMPositionBuilderAtEnd(builder: LLVMBuilderRef, block: LLVMBasicBlockRef);

    pub fn LLVMVoidTypeInContext(c: LLVMContextRef) -> LLVMTypeRef;
    pub fn LLVMInt1TypeInContext(c: LLVMContextRef) -> LLVMTypeRef;
    pub fn LLVMInt8TypeInContext(c: LLVMContextRef) -> LLVMTypeRef;
    pub fn LLVMInt16TypeInContext(c: LLVMContextRef) -> LLVMTypeRef;
    pub fn LLVMInt32TypeInContext(c: LLVMContextRef) -> LLVMTypeRef;
    pub fn LLVMInt64TypeInContext(c: LLVMContextRef) -> LLVMTypeRef;
    pub fn LLVMFloatTypeInContext(c: LLVMContextRef) -> LLVMTypeRef;
    pub fn LLVMDoubleTypeInContext(c: LLVMContextRef) -> LLVMTypeRef;
    pub fn LLVMPointerTypeInContext(c: LLVMContextRef, address_space: c_uint) -> LLVMTypeRef;
    pub fn LLVMStructTypeInContext(
        c: LLVMContextRef,
        element_types: *mut LLVMTypeRef,
        element_count: c_uint,
        packed: LLVMBool,
    ) -> LLVMTypeRef;
    pub fn LLVMArrayType2(element_type: LLVMTypeRef, element_count: u64) -> LLVMTypeRef;
    pub fn LLVMVectorType(element_type: LLVMTypeRef, element_count: c_uint) -> LLVMTypeRef;
    pub fn LLVMFunctionType(
        return_type: LLVMTypeRef,
        param_types: *mut LLVMTypeRef,
        param_count: c_uint,
        is_var_arg: LLVMBool,
    ) -> LLVMTypeRef;

    pub fn LLVMAddFunction(
        m: LLVMModuleRef,
        name: *const c_char,
        function_ty: LLVMTypeRef,
    ) -> LLVMValueRef;
    pub fn LLVMGetNamedFunction(m: LLVMModuleRef, name: *const c_char) -> LLVMValueRef;
    pub fn LLVMGetParam(fn_val: LLVMValueRef, index: c_uint) -> LLVMValueRef;
    pub fn LLVMAppendBasicBlockInContext(
        c: LLVMContextRef,
        fn_val: LLVMValueRef,
        name: *const c_char,
    ) -> LLVMBasicBlockRef;
    pub fn LLVMGetFirstInstruction(bb: LLVMBasicBlockRef) -> LLVMValueRef;
    pub fn LLVMPositionBuilderBefore(b: LLVMBuilderRef, instr: LLVMValueRef);

    pub fn LLVMGetEnumAttributeKindForName(name: *const c_char, s_len: usize) -> c_uint;
    pub fn LLVMCreateEnumAttribute(
        c: LLVMContextRef,
        kind_id: c_uint,
        val: u64,
    ) -> LLVMAttributeRef;
    pub fn LLVMCreateTypeAttribute(
        c: LLVMContextRef,
        kind_id: c_uint,
        type_ref: LLVMTypeRef,
    ) -> LLVMAttributeRef;
    pub fn LLVMAddAttributeAtIndex(f: LLVMValueRef, idx: c_uint, a: LLVMAttributeRef);
    pub fn LLVMAddCallSiteAttribute(c: LLVMValueRef, idx: c_uint, a: LLVMAttributeRef);
    pub fn LLVMSetLinkage(global: LLVMValueRef, linkage: c_int);
    pub fn LLVMSetAlignment(v: LLVMValueRef, bytes: c_uint);

    pub fn LLVMConstNull(ty: LLVMTypeRef) -> LLVMValueRef;
    pub fn LLVMConstInt(
        int_ty: LLVMTypeRef,
        n: c_ulonglong,
        sign_extend: LLVMBool,
    ) -> LLVMValueRef;
    pub fn LLVMConstReal(real_ty: LLVMTypeRef, n: f64) -> LLVMValueRef;
    pub fn LLVMConstStringInContext(
        c: LLVMContextRef,
        str_ptr: *const c_char,
        length: c_uint,
        dont_null_terminate: LLVMBool,
    ) -> LLVMValueRef;
    pub fn LLVMAddGlobal(m: LLVMModuleRef, ty: LLVMTypeRef, name: *const c_char) -> LLVMValueRef;
    pub fn LLVMSetInitializer(global_var: LLVMValueRef, constant_val: LLVMValueRef);
    pub fn LLVMSetGlobalConstant(global_var: LLVMValueRef, is_constant: LLVMBool);
    pub fn LLVMTypeOf(val: LLVMValueRef) -> LLVMTypeRef;

    pub fn LLVMBuildAlloca(b: LLVMBuilderRef, ty: LLVMTypeRef, name: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildLoad2(
        b: LLVMBuilderRef,
        ty: LLVMTypeRef,
        ptr: LLVMValueRef,
        name: *const c_char,
    ) -> LLVMValueRef;
    pub fn LLVMBuildStore(b: LLVMBuilderRef, val: LLVMValueRef, ptr: LLVMValueRef) -> LLVMValueRef;
    pub fn LLVMBuildGEP2(
        b: LLVMBuilderRef,
        ty: LLVMTypeRef,
        pointer: LLVMValueRef,
        indices: *mut LLVMValueRef,
        num_indices: c_uint,
        name: *const c_char,
    ) -> LLVMValueRef;
    pub fn LLVMBuildStructGEP2(
        b: LLVMBuilderRef,
        ty: LLVMTypeRef,
        pointer: LLVMValueRef,
        idx: c_uint,
        name: *const c_char,
    ) -> LLVMValueRef;
    pub fn LLVMBuildExtractValue(
        b: LLVMBuilderRef,
        agg_val: LLVMValueRef,
        index: c_uint,
        name: *const c_char,
    ) -> LLVMValueRef;
    pub fn LLVMBuildInsertValue(
        b: LLVMBuilderRef,
        agg_val: LLVMValueRef,
        elt_val: LLVMValueRef,
        index: c_uint,
        name: *const c_char,
    ) -> LLVMValueRef;
    pub fn LLVMBuildMemCpy(
        b: LLVMBuilderRef,
        dst: LLVMValueRef,
        dst_align: c_uint,
        src: LLVMValueRef,
        src_align: c_uint,
        size: LLVMValueRef,
    ) -> LLVMValueRef;

    pub fn LLVMBuildAdd(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildSub(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildMul(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildSDiv(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildUDiv(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildSRem(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildURem(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildAnd(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildOr(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildXor(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildShl(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildLShr(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildAShr(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildNeg(b: LLVMBuilderRef, v: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildNot(b: LLVMBuilderRef, v: LLVMValueRef, n: *const c_char) -> LLVMValueRef;

    pub fn LLVMBuildFAdd(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildFSub(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildFMul(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildFDiv(b: LLVMBuilderRef, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildFNeg(b: LLVMBuilderRef, v: LLVMValueRef, n: *const c_char) -> LLVMValueRef;

    pub fn LLVMBuildICmp(b: LLVMBuilderRef, op: c_int, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildFCmp(b: LLVMBuilderRef, op: c_int, l: LLVMValueRef, r: LLVMValueRef, n: *const c_char) -> LLVMValueRef;

    pub fn LLVMBuildTrunc(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildZExt(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildSExt(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildSIToFP(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildUIToFP(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildFPToSI(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildFPToUI(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildFPTrunc(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildFPExt(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildPtrToInt(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;
    pub fn LLVMBuildIntToPtr(b: LLVMBuilderRef, v: LLVMValueRef, dest: LLVMTypeRef, n: *const c_char) -> LLVMValueRef;

    pub fn LLVMBuildSelect(
        b: LLVMBuilderRef,
        cond: LLVMValueRef,
        then_val: LLVMValueRef,
        else_val: LLVMValueRef,
        name: *const c_char,
    ) -> LLVMValueRef;
    pub fn LLVMLookupIntrinsicID(name: *const c_char, name_len: usize) -> c_uint;
    pub fn LLVMGetIntrinsicDeclaration(
        m: LLVMModuleRef,
        id: c_uint,
        overload_types: *mut LLVMTypeRef,
        overload_count: usize,
    ) -> LLVMValueRef;
    pub fn LLVMBuildCall2(
        b: LLVMBuilderRef,
        ty: LLVMTypeRef,
        f: LLVMValueRef,
        args: *mut LLVMValueRef,
        num_args: c_uint,
        name: *const c_char,
    ) -> LLVMValueRef;

    pub fn LLVMBuildRet(b: LLVMBuilderRef, v: LLVMValueRef) -> LLVMValueRef;
    pub fn LLVMBuildRetVoid(b: LLVMBuilderRef) -> LLVMValueRef;
    pub fn LLVMBuildBr(b: LLVMBuilderRef, dest: LLVMBasicBlockRef) -> LLVMValueRef;
    pub fn LLVMBuildCondBr(
        b: LLVMBuilderRef,
        cond: LLVMValueRef,
        then_bb: LLVMBasicBlockRef,
        else_bb: LLVMBasicBlockRef,
    ) -> LLVMValueRef;
    pub fn LLVMBuildUnreachable(b: LLVMBuilderRef) -> LLVMValueRef;

    pub fn LLVMVerifyModule(
        m: LLVMModuleRef,
        action: c_int,
        out_message: *mut *mut c_char,
    ) -> LLVMBool;

    pub fn LLVMInitializeX86TargetInfo();
    pub fn LLVMInitializeX86Target();
    pub fn LLVMInitializeX86TargetMC();
    pub fn LLVMInitializeX86AsmPrinter();

    pub fn LLVMGetTargetFromTriple(
        triple: *const c_char,
        t: *mut LLVMTargetRef,
        error_message: *mut *mut c_char,
    ) -> LLVMBool;
    pub fn LLVMCreateTargetMachine(
        t: LLVMTargetRef,
        triple: *const c_char,
        cpu: *const c_char,
        features: *const c_char,
        level: c_int,
        reloc: c_int,
        code_model: c_int,
    ) -> LLVMTargetMachineRef;
    pub fn LLVMDisposeTargetMachine(t: LLVMTargetMachineRef);
    pub fn LLVMCreateTargetDataLayout(t: LLVMTargetMachineRef) -> LLVMTargetDataRef;
    pub fn LLVMCopyStringRepOfTargetData(td: LLVMTargetDataRef) -> *mut c_char;
    pub fn LLVMDisposeTargetData(td: LLVMTargetDataRef);
    pub fn LLVMTargetMachineEmitToMemoryBuffer(
        t: LLVMTargetMachineRef,
        m: LLVMModuleRef,
        codegen: c_int,
        error_message: *mut *mut c_char,
        out_mem_buf: *mut LLVMMemoryBufferRef,
    ) -> LLVMBool;

    pub fn LLVMGetBufferStart(mem_buf: LLVMMemoryBufferRef) -> *const c_char;
    pub fn LLVMGetBufferSize(mem_buf: LLVMMemoryBufferRef) -> usize;
    pub fn LLVMDisposeMemoryBuffer(mem_buf: LLVMMemoryBufferRef);

    pub fn LLVMCreatePassBuilderOptions() -> LLVMPassBuilderOptionsRef;
    pub fn LLVMDisposePassBuilderOptions(options: LLVMPassBuilderOptionsRef);
    pub fn LLVMRunPasses(
        m: LLVMModuleRef,
        passes: *const c_char,
        tm: LLVMTargetMachineRef,
        options: LLVMPassBuilderOptionsRef,
    ) -> LLVMErrorRef;
    pub fn LLVMGetErrorMessage(err: LLVMErrorRef) -> *mut c_char;
    pub fn LLVMDisposeErrorMessage(err_msg: *mut c_char);
}

static INIT_X86: Once = Once::new();
static LLVM_VERSION: OnceLock<String> = OnceLock::new();

/// Queries the runtime LLVM library version once via `LLVMGetVersion`.
pub fn llvm_version() -> &'static str {
    LLVM_VERSION
        .get_or_init(|| {
            let (mut maj, mut min, mut pat): (c_uint, c_uint, c_uint) = (0, 0, 0);
            // SAFETY: Valid writable out-pointers matching `LLVMGetVersion` signature.
            unsafe { LLVMGetVersion(&mut maj, &mut min, &mut pat) };
            format!("{maj}.{min}.{pat}")
        })
        .as_str()
}

/// Initializes only the LLVM backend components required by `arch`.
///
/// Unimplemented architectures return an explicit error instead of silently
/// initializing x86 or paying unnecessary initialization overhead.
pub fn init_target(arch: TargetArch) -> Result<(), String> {
    match arch {
        TargetArch::X86_64 => {
            INIT_X86.call_once(|| {
                // SAFETY: Called once via `Once` before any X86 target lookup.
                unsafe {
                    LLVMInitializeX86TargetInfo();
                    LLVMInitializeX86Target();
                    LLVMInitializeX86TargetMC();
                    LLVMInitializeX86AsmPrinter();
                }
            });
            Ok(())
        }
        TargetArch::AArch64 => Err(
            "LLVM target backend for architecture 'aarch64' is not yet enabled in this build"
                .to_owned(),
        ),
    }
}

pub fn init_x86_target() {
    let _ = init_target(TargetArch::X86_64);
}

unsafe fn take_llvm_message(ptr: *mut c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let s = CStr::from_ptr(ptr).to_string_lossy().into_owned();
    LLVMDisposeMessage(ptr);
    s
}

pub struct LlvmContext {
    pub raw: LLVMContextRef,
}

impl LlvmContext {
    pub fn new() -> Self {
        // SAFETY: Exclusively owned context handle.
        let raw = unsafe { LLVMContextCreate() };
        assert!(!raw.is_null(), "LLVMContextCreate returned null");
        LlvmContext { raw }
    }
}

impl Default for LlvmContext {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for LlvmContext {
    fn drop(&mut self) {
        // SAFETY: Dropped after child modules/builders.
        unsafe { LLVMContextDispose(self.raw) };
    }
}

pub struct LlvmModule {
    pub raw: LLVMModuleRef,
}

impl LlvmModule {
    pub fn new(ctx: &LlvmContext, name: &str) -> Self {
        let cname = CString::new(name).expect("module name contains NUL");
        // SAFETY: Valid context and NUL-terminated name.
        let raw = unsafe { LLVMModuleCreateWithNameInContext(cname.as_ptr(), ctx.raw) };
        assert!(!raw.is_null(), "LLVMModuleCreateWithNameInContext returned null");
        LlvmModule { raw }
    }

    pub fn verify(&self) -> Result<(), String> {
        let mut msg: *mut c_char = ptr::null_mut();
        // SAFETY: Valid module; `msg` owned by LLVM if non-null.
        let failed =
            unsafe { LLVMVerifyModule(self.raw, LLVMVerifierFailureAction_ReturnStatus, &mut msg) };
        if failed != 0 {
            Err(unsafe { take_llvm_message(msg) })
        } else {
            if !msg.is_null() {
                unsafe { LLVMDisposeMessage(msg) };
            }
            Ok(())
        }
    }

    pub fn print_ir(&self) -> String {
        // SAFETY: Valid module; disposes returned string via LLVMDisposeMessage.
        unsafe { take_llvm_message(LLVMPrintModuleToString(self.raw)) }
    }
}

impl Drop for LlvmModule {
    fn drop(&mut self) {
        // SAFETY: Exclusively owned module.
        unsafe { LLVMDisposeModule(self.raw) };
    }
}

pub struct LlvmBuilder {
    pub raw: LLVMBuilderRef,
}

impl LlvmBuilder {
    pub fn new(ctx: &LlvmContext) -> Self {
        // SAFETY: Valid context.
        let raw = unsafe { LLVMCreateBuilderInContext(ctx.raw) };
        assert!(!raw.is_null(), "LLVMCreateBuilderInContext returned null");
        LlvmBuilder { raw }
    }
}

impl Drop for LlvmBuilder {
    fn drop(&mut self) {
        // SAFETY: Exclusively owned builder.
        unsafe { LLVMDisposeBuilder(self.raw) };
    }
}

pub struct LlvmTargetMachine {
    pub raw: LLVMTargetMachineRef,
}

impl LlvmTargetMachine {
    pub fn new(
        arch: TargetArch,
        triple: &str,
        cpu: &str,
        features: &str,
        opt_level: c_int,
        pic: bool,
    ) -> Result<Self, String> {
        init_target(arch)?;
        let c_triple = CString::new(triple).map_err(|_| "triple contains NUL")?;
        let c_cpu = CString::new(cpu).map_err(|_| "cpu contains NUL")?;
        let c_feat = CString::new(features).map_err(|_| "features contains NUL")?;
        let mut target: LLVMTargetRef = ptr::null_mut();
        let mut err: *mut c_char = ptr::null_mut();
        // SAFETY: Target registered; CStrings valid.
        let failed = unsafe { LLVMGetTargetFromTriple(c_triple.as_ptr(), &mut target, &mut err) };
        if failed != 0 || target.is_null() {
            let msg = unsafe { take_llvm_message(err) };
            return Err(format!("LLVMGetTargetFromTriple('{triple}') failed: {msg}"));
        }
        let reloc = if pic { LLVMRelocPIC } else { LLVMRelocDefault };
        // SAFETY: Valid target and CStrings.
        let raw = unsafe {
            LLVMCreateTargetMachine(
                target,
                c_triple.as_ptr(),
                c_cpu.as_ptr(),
                c_feat.as_ptr(),
                opt_level,
                reloc,
                LLVMCodeModelDefault,
            )
        };
        if raw.is_null() {
            return Err(format!("LLVMCreateTargetMachine('{triple}') returned null"));
        }
        Ok(LlvmTargetMachine { raw })
    }

    /// Queries LLVM's authoritative data layout string for this target machine.
    pub fn data_layout_string(&self) -> String {
        // SAFETY: Valid target machine; disposes returned message and target data.
        unsafe {
            let td = LLVMCreateTargetDataLayout(self.raw);
            let dl_str = LLVMCopyStringRepOfTargetData(td);
            let out = take_llvm_message(dl_str);
            LLVMDisposeTargetData(td);
            out
        }
    }

    pub fn apply_to_module(&self, module: &LlvmModule, triple: &str) -> Result<String, String> {
        let c_triple = CString::new(triple).map_err(|_| "triple contains NUL")?;
        // SAFETY: Valid handles; frees layout string and target data.
        let dl = unsafe {
            LLVMSetTarget(module.raw, c_triple.as_ptr());
            let td = LLVMCreateTargetDataLayout(self.raw);
            let dl_str = LLVMCopyStringRepOfTargetData(td);
            LLVMSetDataLayout(module.raw, dl_str);
            let out = take_llvm_message(dl_str);
            LLVMDisposeTargetData(td);
            out
        };
        Ok(dl)
    }

    pub fn run_passes(&self, module: &LlvmModule, pipeline: &str) -> Result<(), String> {
        let c_passes = CString::new(pipeline).map_err(|_| "pass pipeline contains NUL")?;
        // SAFETY: Valid handles; disposes error message if non-null.
        unsafe {
            let opts = LLVMCreatePassBuilderOptions();
            let err = LLVMRunPasses(module.raw, c_passes.as_ptr(), self.raw, opts);
            LLVMDisposePassBuilderOptions(opts);
            if !err.is_null() {
                let msg_ptr = LLVMGetErrorMessage(err);
                let msg = CStr::from_ptr(msg_ptr).to_string_lossy().into_owned();
                LLVMDisposeErrorMessage(msg_ptr);
                return Err(format!("LLVMRunPasses('{pipeline}') failed: {msg}"));
            }
        }
        Ok(())
    }

    pub fn emit_object(&self, module: &LlvmModule) -> Result<Vec<u8>, String> {
        let mut err: *mut c_char = ptr::null_mut();
        let mut buf: LLVMMemoryBufferRef = ptr::null_mut();
        // SAFETY: Copies emitted bytes before disposing LLVM memory buffer.
        let failed = unsafe {
            LLVMTargetMachineEmitToMemoryBuffer(
                self.raw,
                module.raw,
                LLVMObjectFile,
                &mut err,
                &mut buf,
            )
        };
        if failed != 0 {
            let msg = unsafe { take_llvm_message(err) };
            return Err(format!("LLVMTargetMachineEmitToMemoryBuffer failed: {msg}"));
        }
        let bytes = unsafe {
            let start = LLVMGetBufferStart(buf) as *const u8;
            let len = LLVMGetBufferSize(buf);
            let out = slice::from_raw_parts(start, len).to_vec();
            LLVMDisposeMemoryBuffer(buf);
            out
        };
        Ok(bytes)
    }
}

impl Drop for LlvmTargetMachine {
    fn drop(&mut self) {
        // SAFETY: Exclusively owned target machine.
        unsafe { LLVMDisposeTargetMachine(self.raw) };
    }
}
