#![deny(unsafe_code)]

//! Backend-independent mid-level SSA IR (`AIR`) and codegen boundary (ADR-003, ADR-004).

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UnwindMode {
    /// Prototype default (`ADR-014`). `Unwind` is reserved for future hosted targets.
    Abort,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OptLevel {
    Dev,
    ReleaseO2,
    ReleaseO3,
    Lean,
}

#[derive(Clone, Debug)]
pub struct TargetSpec {
    pub triple: String,
    pub cpu: String,
    pub features: String,
    pub unwind: UnwindMode,
    pub pic: bool,
}

impl TargetSpec {
    pub fn host_x86_64_linux() -> Self {
        TargetSpec {
            triple: "x86_64-unknown-linux-gnu".to_owned(),
            cpu: "x86-64".to_owned(),
            features: String::new(),
            unwind: UnwindMode::Abort,
            pic: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ObjectArtifact {
    pub bytes: Vec<u8>,
    pub backend_name: &'static str,
    pub llvm_ir_text: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CodegenError {
    pub message: String,
}

impl CodegenError {
    pub fn new(msg: impl Into<String>) -> Self {
        CodegenError {
            message: msg.into(),
        }
    }
}

/// Narrow placeholder container expanded during vertical slice implementation.
#[derive(Clone, Debug, Default)]
pub struct AirModule {
    pub name: String,
}

pub trait CodegenBackend {
    fn name(&self) -> &'static str;
    fn compile_unit(
        &self,
        unit: &AirModule,
        target: &TargetSpec,
        opt: OptLevel,
        verify_ir: bool,
        emit_ir_text: bool,
    ) -> Result<ObjectArtifact, CodegenError>;
}
