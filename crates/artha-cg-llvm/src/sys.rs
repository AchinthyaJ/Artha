//! Isolated raw `extern "C"` bindings to the locally installed LLVM 23.1.5 C API
//! (`/usr/lib/libLLVM-23.so`, verified against `/usr/include/llvm-c/*.h`).

#![allow(non_camel_case_types, non_upper_case_globals, dead_code, unsafe_code)]

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_uint, c_ulonglong};
use std::ptr;
use std::slice;
use std::sync::Once;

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
pub const LLVMRelocStatic: c_int = 1;
pub const LLVMRelocPIC: c_int = 2;
pub const LLVMCodeModelDefault: c_int = 0;
pub const LLVMObjectFile: c_int = 1;

extern "C" {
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
    pub fn LLVMInt32TypeInContext(c: LLVMContextRef) -> LLVMTypeRef;
    pub fn LLVMInt64TypeInContext(c: LLVMContextRef) -> LLVMTypeRef;
    pub fn LLVMPointerTypeInContext(c: LLVMContextRef, address_space: c_uint) -> LLVMTypeRef;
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
    pub fn LLVMGetParam(fn_val: LLVMValueRef, index: c_uint) -> LLVMValueRef;
    pub fn LLVMAppendBasicBlockInContext(
        c: LLVMContextRef,
        fn_val: LLVMValueRef,
        name: *const c_char,
    ) -> LLVMBasicBlockRef;

    pub fn LLVMConstInt(
        int_ty: LLVMTypeRef,
        n: c_ulonglong,
        sign_extend: LLVMBool,
    ) -> LLVMValueRef;
    pub fn LLVMBuildAdd(
        b: LLVMBuilderRef,
        lhs: LLVMValueRef,
        rhs: LLVMValueRef,
        name: *const c_char,
    ) -> LLVMValueRef;
    pub fn LLVMBuildRet(b: LLVMBuilderRef, v: LLVMValueRef) -> LLVMValueRef;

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

pub fn init_x86_target() {
    INIT_X86.call_once(|| {
        // SAFETY: LLVM target registration functions are called once via `Once`.
        unsafe {
            LLVMInitializeX86TargetInfo();
            LLVMInitializeX86Target();
            LLVMInitializeX86TargetMC();
            LLVMInitializeX86AsmPrinter();
        }
    });
}

/// SAFETY helper: converts an LLVM-owned NUL-terminated message into a Rust String
/// and disposes the LLVM allocation.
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
        // SAFETY: Returns a fresh context owned exclusively by this wrapper.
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
        // SAFETY: Context is dropped after any child modules/builders created from it.
        unsafe { LLVMContextDispose(self.raw) };
    }
}

pub struct LlvmModule {
    pub raw: LLVMModuleRef,
}

impl LlvmModule {
    pub fn new(ctx: &LlvmContext, name: &str) -> Self {
        let cname = CString::new(name).expect("module name contains NUL");
        // SAFETY: `ctx.raw` is valid and `cname` is NUL-terminated.
        let raw = unsafe { LLVMModuleCreateWithNameInContext(cname.as_ptr(), ctx.raw) };
        assert!(!raw.is_null(), "LLVMModuleCreateWithNameInContext returned null");
        LlvmModule { raw }
    }

    pub fn verify(&self) -> Result<(), String> {
        let mut msg: *mut c_char = ptr::null_mut();
        // SAFETY: `self.raw` is valid; `msg` receives either null or an LLVM-owned string.
        let failed =
            unsafe { LLVMVerifyModule(self.raw, LLVMVerifierFailureAction_ReturnStatus, &mut msg) };
        if failed != 0 {
            let err = unsafe { take_llvm_message(msg) };
            Err(err)
        } else {
            if !msg.is_null() {
                unsafe { LLVMDisposeMessage(msg) };
            }
            Ok(())
        }
    }

    pub fn print_ir(&self) -> String {
        // SAFETY: `self.raw` is valid and returns an LLVM-owned C string.
        unsafe { take_llvm_message(LLVMPrintModuleToString(self.raw)) }
    }
}

impl Drop for LlvmModule {
    fn drop(&mut self) {
        // SAFETY: Exclusively owned module handle.
        unsafe { LLVMDisposeModule(self.raw) };
    }
}

pub struct LlvmBuilder {
    pub raw: LLVMBuilderRef,
}

impl LlvmBuilder {
    pub fn new(ctx: &LlvmContext) -> Self {
        // SAFETY: `ctx.raw` is valid.
        let raw = unsafe { LLVMCreateBuilderInContext(ctx.raw) };
        assert!(!raw.is_null(), "LLVMCreateBuilderInContext returned null");
        LlvmBuilder { raw }
    }
}

impl Drop for LlvmBuilder {
    fn drop(&mut self) {
        // SAFETY: Exclusively owned builder handle.
        unsafe { LLVMDisposeBuilder(self.raw) };
    }
}

pub struct LlvmTargetMachine {
    pub raw: LLVMTargetMachineRef,
}

impl LlvmTargetMachine {
    pub fn new(
        triple: &str,
        cpu: &str,
        features: &str,
        opt_level: c_int,
        pic: bool,
    ) -> Result<Self, String> {
        init_x86_target();
        let c_triple = CString::new(triple).map_err(|_| "triple contains NUL")?;
        let c_cpu = CString::new(cpu).map_err(|_| "cpu contains NUL")?;
        let c_feat = CString::new(features).map_err(|_| "features contains NUL")?;

        let mut target: LLVMTargetRef = ptr::null_mut();
        let mut err: *mut c_char = ptr::null_mut();
        // SAFETY: Target registered by `init_x86_target`; pointers valid & NUL-terminated.
        let failed = unsafe { LLVMGetTargetFromTriple(c_triple.as_ptr(), &mut target, &mut err) };
        if failed != 0 || target.is_null() {
            let msg = unsafe { take_llvm_message(err) };
            return Err(format!("LLVMGetTargetFromTriple('{triple}') failed: {msg}"));
        }

        let reloc = if pic { LLVMRelocPIC } else { LLVMRelocDefault };
        // SAFETY: All pointers valid; `target` came from `LLVMGetTargetFromTriple`.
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

    pub fn apply_to_module(&self, module: &LlvmModule, triple: &str) -> Result<(), String> {
        let c_triple = CString::new(triple).map_err(|_| "triple contains NUL")?;
        // SAFETY: Valid handles; layout string disposed via LLVMDisposeMessage.
        unsafe {
            LLVMSetTarget(module.raw, c_triple.as_ptr());
            let td = LLVMCreateTargetDataLayout(self.raw);
            let dl_str = LLVMCopyStringRepOfTargetData(td);
            LLVMSetDataLayout(module.raw, dl_str);
            LLVMDisposeMessage(dl_str);
            LLVMDisposeTargetData(td);
        }
        Ok(())
    }

    pub fn run_passes(&self, module: &LlvmModule, pipeline: &str) -> Result<(), String> {
        let c_passes = CString::new(pipeline).map_err(|_| "pass pipeline contains NUL")?;
        // SAFETY: Valid module, target machine, and options; error consumed if non-null.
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
        // SAFETY: Valid handles; copies emitted object bytes before disposing LLVM buffer.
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
        // SAFETY: Exclusively owned target machine handle.
        unsafe { LLVMDisposeTargetMachine(self.raw) };
    }
}
