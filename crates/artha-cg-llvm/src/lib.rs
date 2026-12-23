#![deny(unsafe_code)]

//! LLVM 23.1.5 C API backend (ADR-004).
//!
//! All `unsafe` FFI calls are isolated in `sys.rs`.

pub mod sys;

use artha_ir::{AirModule, CodegenBackend, CodegenError, ObjectArtifact, OptLevel, TargetSpec};

pub struct LlvmBackend;

impl LlvmBackend {
    pub fn new() -> Self {
        LlvmBackend
    }

    /// Smoke-checks the local LLVM 23.1.5 library by creating a context,
    /// constructing `smoke_add(i32, i32) -> i32`, verifying IR, running `default<O2>`,
    /// and emitting an ELF64 object buffer.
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
    use std::ffi::CString;
    let fn_name = CString::new("smoke_add").unwrap();
    let bb_name = CString::new("entry").unwrap();
    let sum_name = CString::new("sum").unwrap();
    // SAFETY: `ctx`, `module`, and `builder` are live owned LLVM handles; all CStrings are valid.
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

impl CodegenBackend for LlvmBackend {
    fn name(&self) -> &'static str {
        "llvm-23-c-api"
    }

    fn compile_unit(
        &self,
        unit: &AirModule,
        target: &TargetSpec,
        opt: OptLevel,
        verify_ir: bool,
        emit_ir_text: bool,
    ) -> Result<ObjectArtifact, CodegenError> {
        let ctx = sys::LlvmContext::new();
        let module = sys::LlvmModule::new(&ctx, &unit.name);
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

        if verify_ir {
            module.verify().map_err(CodegenError::new)?;
        }
        let passes = match opt {
            OptLevel::Dev => "default<O0>",
            OptLevel::Lean | OptLevel::ReleaseO2 => "default<O2>",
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
        assert!(obj.len() > 64, "ELF object unexpectedly small: {} bytes", obj.len());
        assert_eq!(&obj[0..4], b"\x7fELF", "output missing ELF magic header");
        assert_eq!(obj[4], 2, "expected ELFCLASS64");
    }
}
