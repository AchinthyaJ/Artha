#![deny(unsafe_code)]

//! Compiler driver orchestrating all 12 pipeline stages, Day-1 `--timings`,
//! backend invocation, and ELF64 linking (`mold` -> `ld.lld` -> `ld`).

pub mod timings;

use artha_cg_llvm::LlvmBackend;
use artha_ir::OptLevel;
use std::path::PathBuf;
use timings::Timings;

#[derive(Clone, Debug)]
pub struct CompileOptions {
    pub input: PathBuf,
    pub output: Option<PathBuf>,
    pub opt: OptLevel,
    pub verify_ir: bool,
    pub emit_air: bool,
    pub emit_llvm: bool,
    pub timings: bool,
    pub timings_json: bool,
}

pub fn run_llvm_smoke(timings: &mut Timings) -> Result<usize, String> {
    let bytes = timings
        .measure("llvm_smoke_elf", LlvmBackend::smoke_test_elf)
        .map_err(|e| e.message)?;
    timings.counters.object_bytes = bytes.len();
    Ok(bytes.len())
}
