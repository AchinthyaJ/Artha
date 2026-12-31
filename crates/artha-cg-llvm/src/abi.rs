//! Platform C ABI boundary isolating calling-convention-specific lowering.
//!
//! - `x86_64-unknown-linux-gnu` (`CallingConv::SysVAmd64`): full System V AMD64
//!   aggregate classification in [`crate::sysv`].
//! - `x86_64-pc-windows-msvc` (`CallingConv::Win64`): Microsoft x64 scalar and
//!   `#[repr(C)]` aggregate C ABI classification in [`crate::win64`] (verified
//!   bidirectionally against `clang-cl` and MSVC `cl.exe` on `windows-latest` CI).
//!   Non-`#[repr(C)]`, zero-sized, payload-enum, and Artha view types are
//!   explicitly rejected on `extern "C"` boundaries.
//! - macOS targets (`x86_64-apple-darwin`, `aarch64-apple-darwin`): unimplemented;
//!   refuse to fall back to System V AMD64.

pub use crate::sysv::{DirectKind, Eightbyte, FnAbi, PassAbi, RegClass};

use crate::SanitizeFlags;
use artha_ir::{CallingConv, CodegenError, TargetSpec};
use artha_sema::layout::LayoutCache;
use artha_sema::{EnumDef, StructDef, TypeId, TypeInterner};

/// Validates that the requested target and sanitizer configuration are
/// implemented by this backend before initializing LLVM or touching caches.
pub fn validate_target_for_codegen(
    target: &TargetSpec,
    sanitize: SanitizeFlags,
) -> Result<(), CodegenError> {
    target
        .ensure_codegen_supported()
        .map_err(|e| CodegenError::new(e.to_string()))?;
    target
        .ensure_c_abi_supported()
        .map_err(|e| CodegenError::new(e.to_string()))?;
    if sanitize != SanitizeFlags::default() {
        target
            .ensure_sanitize_flags_supported(sanitize.address, sanitize.undefined, sanitize.thread)
            .map_err(|e| CodegenError::new(e.to_string()))?;
    }
    Ok(())
}

/// Classifies a function signature according to `target.calling_conv`.
///
/// Refuses to fall back to System V AMD64 for unimplemented calling conventions.
pub fn classify_fn_for_target(
    target: &TargetSpec,
    fn_name: &str,
    is_extern_c: bool,
    param_tys: &[(TypeId, bool /* is_inout */)],
    ret_ty: TypeId,
    types: &TypeInterner,
    structs: &[StructDef],
    enums: &[EnumDef],
    layouts: &mut LayoutCache,
) -> Result<FnAbi, CodegenError> {
    match target.calling_conv {
        CallingConv::SysVAmd64 => {
            target
                .ensure_c_abi_supported()
                .map_err(|e| CodegenError::new(e.to_string()))?;
            Ok(crate::sysv::classify_fn(
                param_tys, ret_ty, types, structs, enums, layouts,
            ))
        }
        CallingConv::Win64 => {
            target
                .ensure_c_abi_supported()
                .map_err(|e| CodegenError::new(e.to_string()))?;
            crate::win64::classify_fn(
                fn_name,
                is_extern_c,
                param_tys,
                ret_ty,
                types,
                structs,
                enums,
                layouts,
            )
        }
        CallingConv::Aapcs64Darwin => Err(CodegenError::new(format!(
            "Apple ARM64 (AAPCS64) calling convention is not yet implemented for target '{}'; \
             refusing to fall back to System V AMD64 ABI",
            target.triple
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unimplemented_targets_never_fall_back_to_sysv() {
        let mut types = TypeInterner::new();
        let mut layouts = LayoutCache::new();
        let params = [(TypeInterner::I32, false)];

        for triple in ["x86_64-apple-darwin", "aarch64-apple-darwin"] {
            let target = TargetSpec::from_triple(triple).unwrap();
            let err = classify_fn_for_target(
                &target,
                "f",
                true,
                &params,
                TypeInterner::I32,
                &types,
                &[],
                &[],
                &mut layouts,
            )
            .unwrap_err();
            assert!(
                err.message.contains("refusing to fall back to System V"),
                "unexpected error for {triple}: {}",
                err.message
            );
            assert!(validate_target_for_codegen(&target, SanitizeFlags::default()).is_err());
        }

        let linux = TargetSpec::linux_x86_64();
        assert!(validate_target_for_codegen(&linux, SanitizeFlags::default()).is_ok());
        assert!(classify_fn_for_target(
            &linux,
            "f",
            true,
            &params,
            TypeInterner::I32,
            &types,
            &[],
            &[],
            &mut layouts,
        )
        .is_ok());

        let win = TargetSpec::from_triple("x86_64-pc-windows-msvc").unwrap();
        assert!(validate_target_for_codegen(&win, SanitizeFlags::default()).is_ok());
        assert!(validate_target_for_codegen(
            &win,
            SanitizeFlags {
                address: true,
                undefined: false,
                thread: false
            }
        )
        .is_ok());
        assert!(validate_target_for_codegen(
            &win,
            SanitizeFlags {
                address: false,
                undefined: true,
                thread: false
            }
        )
        .is_err());
        assert!(validate_target_for_codegen(
            &win,
            SanitizeFlags {
                address: false,
                undefined: false,
                thread: true
            }
        )
        .is_err());
        assert!(classify_fn_for_target(
            &win,
            "f",
            true,
            &params,
            TypeInterner::I32,
            &types,
            &[],
            &[],
            &mut layouts,
        )
        .is_ok());
        let _ = &mut types;
    }
}
