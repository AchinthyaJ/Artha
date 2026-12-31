//! Centralized host and compilation target specifications.
//!
//! Strictly separates two distinct concepts:
//! - [`HostSpec`]: the machine, OS, and ABI on which `arthac` itself executes.
//! - [`TargetSpec`]: the architecture, OS, ABI, calling convention, object format,
//!   pointer width, endianness, and capabilities for which `arthac` generates code.
//!
//! Recognizing a target triple (such as `x86_64-pc-windows-msvc` or
//! `aarch64-apple-darwin`) does **not** imply that code generation, C ABI lowering,
//! linking, or sanitizer support is implemented for that target. Unsupported
//! targets fail deterministically via [`TargetError`].

use crate::UnwindMode;
use std::fmt;

/// Supported/recognized target CPU architectures.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TargetArch {
    X86_64,
    AArch64,
}

impl TargetArch {
    pub const fn as_str(self) -> &'static str {
        match self {
            TargetArch::X86_64 => "x86_64",
            TargetArch::AArch64 => "aarch64",
        }
    }

    pub const fn default_cpu(self) -> &'static str {
        match self {
            TargetArch::X86_64 => "x86-64",
            TargetArch::AArch64 => "generic",
        }
    }

    pub const fn pointer_width(self) -> PointerWidth {
        match self {
            TargetArch::X86_64 | TargetArch::AArch64 => PointerWidth::W64,
        }
    }

    pub const fn endianness(self) -> Endianness {
        match self {
            TargetArch::X86_64 | TargetArch::AArch64 => Endianness::Little,
        }
    }
}

/// Supported/recognized operating systems.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TargetOs {
    Linux,
    Windows,
    MacOs,
}

impl TargetOs {
    pub const fn as_str(self) -> &'static str {
        match self {
            TargetOs::Linux => "linux",
            TargetOs::Windows => "windows",
            TargetOs::MacOs => "macos",
        }
    }

    pub const fn is_unix(self) -> bool {
        matches!(self, TargetOs::Linux | TargetOs::MacOs)
    }
}

/// Target environment / ABI family.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TargetAbi {
    Gnu,
    Msvc,
    Darwin,
}

impl TargetAbi {
    pub const fn as_str(self) -> &'static str {
        match self {
            TargetAbi::Gnu => "gnu",
            TargetAbi::Msvc => "msvc",
            TargetAbi::Darwin => "darwin",
        }
    }
}

/// Platform C calling convention used at `extern "C"` boundaries.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum CallingConv {
    SysVAmd64,
    Win64,
    Aapcs64Darwin,
}

impl CallingConv {
    pub const fn as_str(self) -> &'static str {
        match self {
            CallingConv::SysVAmd64 => "sysv-amd64",
            CallingConv::Win64 => "win64",
            CallingConv::Aapcs64Darwin => "aapcs64-darwin",
        }
    }

    /// True for calling conventions with an implemented (full or minimal) lowering.
    pub const fn is_implemented(self) -> bool {
        matches!(self, CallingConv::SysVAmd64 | CallingConv::Win64)
    }
}

/// Relocatable object file container format.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ObjectFormat {
    Elf,
    Coff,
    MachO,
}

impl ObjectFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            ObjectFormat::Elf => "elf",
            ObjectFormat::Coff => "coff",
            ObjectFormat::MachO => "macho",
        }
    }

    /// Validates a cached/emitted object file header against this container format.
    pub fn validate_object_header(self, bytes: &[u8]) -> bool {
        match self {
            ObjectFormat::Elf => bytes.len() >= 64 && &bytes[0..4] == b"\x7fELF" && bytes[4] == 2,
            ObjectFormat::Coff => {
                if bytes.len() < 20 {
                    return false;
                }
                let machine = u16::from_le_bytes([bytes[0], bytes[1]]);
                matches!(machine, 0x8664 | 0xaa64)
            }
            ObjectFormat::MachO => {
                bytes.len() >= 32 && u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) == 0xfeed_facf
            }
        }
    }

    /// Validates both container format and CPU architecture machine field so an
    /// object compiled for a different architecture cannot pass cache validation.
    pub fn validate_for_arch(self, bytes: &[u8], arch: TargetArch) -> bool {
        if !self.validate_object_header(bytes) {
            return false;
        }
        match self {
            ObjectFormat::Elf => {
                // ELF64 little-endian e_machine at offset 18..20.
                let machine = u16::from_le_bytes([bytes[18], bytes[19]]);
                match arch {
                    TargetArch::X86_64 => machine == 0x003e,
                    TargetArch::AArch64 => machine == 0x00b7,
                }
            }
            ObjectFormat::Coff => {
                let machine = u16::from_le_bytes([bytes[0], bytes[1]]);
                match arch {
                    TargetArch::X86_64 => machine == 0x8664,
                    TargetArch::AArch64 => machine == 0xaa64,
                }
            }
            ObjectFormat::MachO => {
                // Mach-O 64-bit cputype at offset 4..8.
                let cputype = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
                match arch {
                    TargetArch::X86_64 => cputype == 0x0100_0007,
                    TargetArch::AArch64 => cputype == 0x0100_000c,
                }
            }
        }
    }
}

/// Byte order of the target architecture.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Endianness {
    Little,
    Big,
}

impl Endianness {
    pub const fn as_str(self) -> &'static str {
        match self {
            Endianness::Little => "little",
            Endianness::Big => "big",
        }
    }
}

/// Pointer/word width of the target architecture.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PointerWidth {
    W32,
    W64,
}

impl PointerWidth {
    pub const fn bytes(self) -> u64 {
        match self {
            PointerWidth::W32 => 4,
            PointerWidth::W64 => 8,
        }
    }

    pub const fn bits(self) -> u32 {
        match self {
            PointerWidth::W32 => 32,
            PointerWidth::W64 => 64,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            PointerWidth::W32 => "32",
            PointerWidth::W64 => "64",
        }
    }
}

/// File naming and platform shim conventions for a target OS.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ArtifactConventions {
    pub obj_ext: &'static str,
    pub exe_ext: &'static str,
    pub static_lib_prefix: &'static str,
    pub static_lib_ext: &'static str,
    pub shared_lib_prefix: &'static str,
    pub shared_lib_ext: &'static str,
    pub native_shim_suffix: &'static str,
}

impl ArtifactConventions {
    pub const LINUX: Self = ArtifactConventions {
        obj_ext: "o",
        exe_ext: "",
        static_lib_prefix: "lib",
        static_lib_ext: "a",
        shared_lib_prefix: "lib",
        shared_lib_ext: "so",
        native_shim_suffix: "linux",
    };

    pub const WINDOWS_MSVC: Self = ArtifactConventions {
        obj_ext: "obj",
        exe_ext: "exe",
        static_lib_prefix: "",
        static_lib_ext: "lib",
        shared_lib_prefix: "",
        shared_lib_ext: "dll",
        native_shim_suffix: "windows",
    };

    pub const MACOS: Self = ArtifactConventions {
        obj_ext: "o",
        exe_ext: "",
        static_lib_prefix: "lib",
        static_lib_ext: "a",
        shared_lib_prefix: "lib",
        shared_lib_ext: "dylib",
        native_shim_suffix: "macos",
    };

    pub fn for_target(os: TargetOs, abi: TargetAbi) -> Self {
        match (os, abi) {
            (TargetOs::Windows, TargetAbi::Msvc) => Self::WINDOWS_MSVC,
            (TargetOs::Windows, _) => Self::WINDOWS_MSVC,
            (TargetOs::MacOs, _) => Self::MACOS,
            (TargetOs::Linux, _) => Self::LINUX,
        }
    }

    pub fn object_filename(&self, stem: &str) -> String {
        format!("{stem}.{}", self.obj_ext)
    }

    pub fn executable_filename(&self, stem: &str) -> String {
        if self.exe_ext.is_empty() {
            stem.to_owned()
        } else {
            format!("{stem}.{}", self.exe_ext)
        }
    }

    pub fn shared_lib_filename(&self, name: &str) -> String {
        format!("{}{name}.{}", self.shared_lib_prefix, self.shared_lib_ext)
    }

    pub fn static_lib_filename(&self, name: &str) -> String {
        format!("{}{name}.{}", self.static_lib_prefix, self.static_lib_ext)
    }
}

/// Explicitly tracked capabilities for a target specification.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TargetCapabilities {
    pub supports_codegen: bool,
    pub supports_linking: bool,
    pub supports_c_abi: bool,
    /// True only when full `extern "C"` aggregate-by-value ABI lowering is implemented.
    pub supports_c_aggregate_abi: bool,
    pub supports_sanitizers: bool,
}

impl TargetCapabilities {
    pub const NONE: Self = TargetCapabilities {
        supports_codegen: false,
        supports_linking: false,
        supports_c_abi: false,
        supports_c_aggregate_abi: false,
        supports_sanitizers: false,
    };

    pub const LINUX_X86_64: Self = TargetCapabilities {
        supports_codegen: true,
        supports_linking: true,
        supports_c_abi: true,
        supports_c_aggregate_abi: true,
        supports_sanitizers: true,
    };

    /// Native Windows x86-64 capability profile (Steps 2 & 3).
    ///
    /// Codegen, scalar and `#[repr(C)]` aggregate Microsoft x64 C ABI, and
    /// native PE/COFF linking are verified on `windows-latest` CI. Sanitizers
    /// remain disabled on Windows pending runtime toolchain integration.
    pub const WINDOWS_X86_64_MINIMAL: Self = TargetCapabilities {
        supports_codegen: true,
        supports_linking: true,
        supports_c_abi: true,
        supports_c_aggregate_abi: true,
        supports_sanitizers: false,
    };
}

/// Deterministic error returned for unknown or unsupported hosts/targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetError {
    UnknownTarget(String),
    UnsupportedTarget {
        triple: String,
        reason: &'static str,
    },
    UnsupportedOperation {
        target: String,
        operation: &'static str,
        reason: &'static str,
    },
    UnsupportedHost(String),
}

impl fmt::Display for TargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TargetError::UnknownTarget(triple) => write!(
                f,
                "unknown target triple '{triple}' (supported: x86_64-unknown-linux-gnu; \
                 recognized but not yet implemented: x86_64-pc-windows-msvc, \
                 x86_64-apple-darwin, aarch64-apple-darwin)"
            ),
            TargetError::UnsupportedTarget { triple, reason } => {
                write!(f, "target '{triple}' is not yet supported: {reason}")
            }
            TargetError::UnsupportedOperation {
                target,
                operation,
                reason,
            } => write!(
                f,
                "{operation} is not supported for target '{target}': {reason}"
            ),
            TargetError::UnsupportedHost(desc) => {
                write!(f, "unsupported compiler host platform: {desc}")
            }
        }
    }
}

impl std::error::Error for TargetError {}

/// Describes the platform on which `arthac` itself is executing.
///
/// Intentionally distinct from [`TargetSpec`] so host properties cannot be
/// silently substituted for target properties.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HostSpec {
    pub arch: TargetArch,
    pub os: TargetOs,
    pub abi: TargetAbi,
    pub triple: &'static str,
}

impl HostSpec {
    /// Detects the host platform on which this `arthac` binary was compiled.
    pub fn detect() -> Result<Self, TargetError> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            Ok(HostSpec {
                arch: TargetArch::X86_64,
                os: TargetOs::Linux,
                abi: TargetAbi::Gnu,
                triple: "x86_64-unknown-linux-gnu",
            })
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            Ok(HostSpec {
                arch: TargetArch::X86_64,
                os: TargetOs::Windows,
                abi: TargetAbi::Msvc,
                triple: "x86_64-pc-windows-msvc",
            })
        }
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        {
            Ok(HostSpec {
                arch: TargetArch::X86_64,
                os: TargetOs::MacOs,
                abi: TargetAbi::Darwin,
                triple: "x86_64-apple-darwin",
            })
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Ok(HostSpec {
                arch: TargetArch::AArch64,
                os: TargetOs::MacOs,
                abi: TargetAbi::Darwin,
                triple: "aarch64-apple-darwin",
            })
        }
        #[cfg(not(any(
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "windows", target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64"),
        )))]
        {
            Err(TargetError::UnsupportedHost(format!(
                "{}-{}",
                std::env::consts::ARCH,
                std::env::consts::OS
            )))
        }
    }

    /// Returns the default compilation target corresponding to this host.
    pub fn default_target(&self) -> Result<TargetSpec, TargetError> {
        TargetSpec::from_triple(self.triple)
    }

    /// True if `target` matches this host's architecture, OS, and ABI.
    pub fn is_same_platform(&self, target: &TargetSpec) -> bool {
        self.arch == target.arch && self.os == target.os && self.abi == target.abi
    }

    /// True if this host can natively link executables for `target`.
    pub fn can_link_for(&self, target: &TargetSpec) -> bool {
        self.is_same_platform(target) && target.capabilities().supports_linking
    }

    /// True if this host can directly execute binaries built for `target`.
    pub fn can_execute(&self, target: &TargetSpec) -> bool {
        self.is_same_platform(target) && target.capabilities().supports_linking
    }
}

/// Complete, typed specification of a compilation target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetSpec {
    pub triple: String,
    pub arch: TargetArch,
    pub os: TargetOs,
    pub abi: TargetAbi,
    pub calling_conv: CallingConv,
    pub object_format: ObjectFormat,
    pub pointer_width: PointerWidth,
    pub endianness: Endianness,
    /// Authoritative LLVM data layout string, populated from LLVM `TargetMachine`
    /// when available rather than duplicated in a static table.
    pub data_layout: Option<String>,
    pub cpu: String,
    pub features: String,
    pub unwind: UnwindMode,
    pub pic: bool,
}

impl TargetSpec {
    /// Returns the currently verified baseline target (`x86_64-unknown-linux-gnu`).
    pub fn linux_x86_64() -> Self {
        TargetSpec {
            triple: "x86_64-unknown-linux-gnu".to_owned(),
            arch: TargetArch::X86_64,
            os: TargetOs::Linux,
            abi: TargetAbi::Gnu,
            calling_conv: CallingConv::SysVAmd64,
            object_format: ObjectFormat::Elf,
            pointer_width: PointerWidth::W64,
            endianness: Endianness::Little,
            data_layout: None,
            cpu: TargetArch::X86_64.default_cpu().to_owned(),
            features: String::new(),
            unwind: UnwindMode::Abort,
            pic: true,
        }
    }

    /// Parses a recognized canonical target triple into a typed [`TargetSpec`].
    ///
    /// Recognizing a triple does **not** imply backend support; callers must
    /// check [`Self::ensure_codegen_supported`] (and ABI/linking/sanitizer checks)
    /// before emitting code or invoking a linker.
    pub fn from_triple(triple: &str) -> Result<Self, TargetError> {
        let (arch, os, abi, calling_conv, object_format) = match triple {
            "x86_64-unknown-linux-gnu" => (
                TargetArch::X86_64,
                TargetOs::Linux,
                TargetAbi::Gnu,
                CallingConv::SysVAmd64,
                ObjectFormat::Elf,
            ),
            "x86_64-pc-windows-msvc" => (
                TargetArch::X86_64,
                TargetOs::Windows,
                TargetAbi::Msvc,
                CallingConv::Win64,
                ObjectFormat::Coff,
            ),
            "x86_64-apple-darwin" => (
                TargetArch::X86_64,
                TargetOs::MacOs,
                TargetAbi::Darwin,
                CallingConv::SysVAmd64,
                ObjectFormat::MachO,
            ),
            "aarch64-apple-darwin" => (
                TargetArch::AArch64,
                TargetOs::MacOs,
                TargetAbi::Darwin,
                CallingConv::Aapcs64Darwin,
                ObjectFormat::MachO,
            ),
            other => return Err(TargetError::UnknownTarget(other.to_owned())),
        };
        Ok(TargetSpec {
            triple: triple.to_owned(),
            arch,
            os,
            abi,
            calling_conv,
            object_format,
            pointer_width: arch.pointer_width(),
            endianness: arch.endianness(),
            data_layout: None,
            cpu: arch.default_cpu().to_owned(),
            features: String::new(),
            unwind: UnwindMode::Abort,
            pic: true,
        })
    }

    pub fn capabilities(&self) -> TargetCapabilities {
        match (self.arch, self.os, self.abi) {
            (TargetArch::X86_64, TargetOs::Linux, TargetAbi::Gnu) => {
                TargetCapabilities::LINUX_X86_64
            }
            (TargetArch::X86_64, TargetOs::Windows, TargetAbi::Msvc) => {
                TargetCapabilities::WINDOWS_X86_64_MINIMAL
            }
            _ => TargetCapabilities::NONE,
        }
    }

    pub fn artifacts(&self) -> ArtifactConventions {
        ArtifactConventions::for_target(self.os, self.abi)
    }

    pub fn is_supported(&self) -> bool {
        self.capabilities().supports_codegen
    }

    pub fn ptr_bytes(&self) -> u64 {
        self.pointer_width.bytes()
    }

    pub fn ptr_bits(&self) -> u32 {
        self.pointer_width.bits()
    }

    pub fn uses_sysv_amd64_abi(&self) -> bool {
        self.calling_conv == CallingConv::SysVAmd64 && self.os == TargetOs::Linux
    }

    pub fn ensure_codegen_supported(&self) -> Result<(), TargetError> {
        if self.capabilities().supports_codegen {
            return Ok(());
        }
        Err(TargetError::UnsupportedTarget {
            triple: self.triple.clone(),
            reason: match (self.os, self.arch) {
                (TargetOs::Windows, TargetArch::X86_64) => {
                    "code generation, Microsoft x64 ABI, COFF/MSVC linking, and Windows stdlib shims are not yet implemented (only x86_64-unknown-linux-gnu is currently supported)"
                }
                (TargetOs::MacOs, TargetArch::X86_64) => {
                    "code generation, macOS Mach-O/Darwin ABI, linking, and macOS stdlib shims are not yet implemented (only x86_64-unknown-linux-gnu is currently supported)"
                }
                (TargetOs::MacOs, TargetArch::AArch64) => {
                    "AArch64 backend, AAPCS64 Darwin ABI, Mach-O linking, and macOS stdlib shims are not yet implemented (only x86_64-unknown-linux-gnu is currently supported)"
                }
                _ => "only x86_64-unknown-linux-gnu is currently supported",
            },
        })
    }

    pub fn ensure_c_abi_supported(&self) -> Result<(), TargetError> {
        if self.capabilities().supports_c_abi && self.calling_conv.is_implemented() {
            return Ok(());
        }
        Err(TargetError::UnsupportedOperation {
            target: self.triple.clone(),
            operation: "C ABI lowering",
            reason: "C ABI lowering is not yet implemented for this target; refusing to fall back to System V ABI",
        })
    }

    pub fn ensure_c_aggregate_abi_supported(&self) -> Result<(), TargetError> {
        if self.capabilities().supports_c_aggregate_abi {
            return Ok(());
        }
        Err(TargetError::UnsupportedOperation {
            target: self.triple.clone(),
            operation: "extern \"C\" aggregate ABI",
            reason: "comprehensive aggregate-by-value C ABI lowering is not yet implemented for this target",
        })
    }

    /// Rejects cross-compilation when `target` does not match `host`.
    pub fn ensure_native_host(&self, host: &HostSpec) -> Result<(), TargetError> {
        if host.is_same_platform(self) {
            return Ok(());
        }
        Err(TargetError::UnsupportedOperation {
            target: self.triple.clone(),
            operation: "cross-compilation",
            reason: "compiling for a target that differs from the compiler host is not yet supported in this step",
        })
    }

    pub fn ensure_linking_supported(&self, host: &HostSpec) -> Result<(), TargetError> {
        if !self.capabilities().supports_linking {
            return Err(TargetError::UnsupportedOperation {
                target: self.triple.clone(),
                operation: "executable linking",
                reason: "platform linker integration is only implemented for x86_64-unknown-linux-gnu",
            });
        }
        if !host.can_link_for(self) {
            return Err(TargetError::UnsupportedOperation {
                target: self.triple.clone(),
                operation: "cross-linking",
                reason: "linking targets that differ from the compiler host is not yet supported",
            });
        }
        Ok(())
    }

    pub fn ensure_sanitizers_supported(&self) -> Result<(), TargetError> {
        if self.capabilities().supports_sanitizers {
            return Ok(());
        }
        Err(TargetError::UnsupportedOperation {
            target: self.triple.clone(),
            operation: "--sanitize",
            reason: "full sanitizer suite (address, undefined, thread) is only implemented for x86_64-unknown-linux-gnu",
        })
    }

    pub fn ensure_sanitize_flags_supported(
        &self,
        address: bool,
        undefined: bool,
        thread: bool,
    ) -> Result<(), TargetError> {
        if !address && !undefined && !thread {
            return Ok(());
        }
        if self.capabilities().supports_sanitizers {
            return Ok(());
        }
        if self.os == TargetOs::Windows && self.arch == TargetArch::X86_64 && address && !undefined && !thread {
            return Ok(());
        }
        if self.os == TargetOs::Windows && self.arch == TargetArch::X86_64 {
            return Err(TargetError::UnsupportedOperation {
                target: self.triple.clone(),
                operation: "--sanitize",
                reason: "only --sanitize=address is supported on x86_64-pc-windows-msvc (--sanitize=undefined and --sanitize=thread remain unimplemented)",
            });
        }
        self.ensure_sanitizers_supported()
    }

    pub fn with_cpu(mut self, cpu: impl Into<String>) -> Self {
        self.cpu = cpu.into();
        self
    }

    pub fn with_data_layout(mut self, data_layout: impl Into<String>) -> Self {
        self.data_layout = Some(data_layout.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_and_target_are_distinct_and_detect_linux() {
        let host = HostSpec::detect().expect("host detection failed");
        let target = host.default_target().expect("default target failed");
        assert!(host.is_same_platform(&target));
        assert_eq!(target.triple, host.triple);
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert!(target.is_supported());
            assert!(target.ensure_codegen_supported().is_ok());
            assert!(target.ensure_c_abi_supported().is_ok());
            assert!(target.ensure_linking_supported(&host).is_ok());
            assert!(target.ensure_sanitizers_supported().is_ok());
            assert_eq!(target.object_format, ObjectFormat::Elf);
            assert_eq!(target.calling_conv, CallingConv::SysVAmd64);
            assert_eq!(target.ptr_bytes(), 8);
            assert_eq!(target.endianness, Endianness::Little);
        }
    }

    #[test]
    fn windows_has_minimal_capabilities_and_macos_stays_unsupported() {
        let win = TargetSpec::from_triple("x86_64-pc-windows-msvc").expect("should recognize win64");
        assert!(win.is_supported());
        assert!(win.capabilities().supports_codegen);
        assert!(win.capabilities().supports_linking);
        assert!(win.capabilities().supports_c_abi);
        assert!(win.capabilities().supports_c_aggregate_abi);
        assert!(!win.capabilities().supports_sanitizers);
        assert!(win.ensure_codegen_supported().is_ok());
        assert!(win.ensure_c_abi_supported().is_ok());
        assert!(win.ensure_c_aggregate_abi_supported().is_ok());
        assert!(win.ensure_sanitizers_supported().is_err());
        assert_eq!(win.object_format, ObjectFormat::Coff);
        assert_eq!(win.calling_conv, CallingConv::Win64);
        assert_eq!(win.artifacts().exe_ext, "exe");
        assert_eq!(win.artifacts().obj_ext, "obj");
        assert_eq!(win.artifacts().shared_lib_ext, "dll");
        assert_eq!(win.artifacts().executable_filename("app"), "app.exe");

        for triple in ["x86_64-apple-darwin", "aarch64-apple-darwin"] {
            let t = TargetSpec::from_triple(triple).expect("should recognize triple");
            assert!(!t.is_supported(), "{triple} must not claim codegen support");
            assert!(!t.capabilities().supports_codegen);
            assert!(!t.capabilities().supports_linking);
            assert!(!t.capabilities().supports_c_abi);
            assert!(!t.capabilities().supports_c_aggregate_abi);
            assert!(!t.capabilities().supports_sanitizers);
            assert!(t.ensure_codegen_supported().is_err());
            assert!(t.ensure_c_abi_supported().is_err());
            assert!(t.ensure_sanitizers_supported().is_err());
        }

        let mac_arm = TargetSpec::from_triple("aarch64-apple-darwin").unwrap();
        assert_eq!(mac_arm.object_format, ObjectFormat::MachO);
        assert_eq!(mac_arm.calling_conv, CallingConv::Aapcs64Darwin);
        assert_eq!(mac_arm.artifacts().shared_lib_ext, "dylib");
    }

    #[test]
    fn unknown_and_nearmiss_triples_fail_deterministically() {
        for bad in [
            "",
            "x86_64-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "aarch64-pc-windows-msvc",
            "wasm32-unknown-unknown",
            "not-a-triple",
        ] {
            let err = TargetSpec::from_triple(bad).unwrap_err();
            assert!(matches!(err, TargetError::UnknownTarget(_)), "for '{bad}': {err}");
        }
    }

    #[test]
    fn object_header_validation_matches_format() {
        let mut elf = vec![0u8; 64];
        elf[0..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        elf[18..20].copy_from_slice(&0x003eu16.to_le_bytes());
        assert!(ObjectFormat::Elf.validate_object_header(&elf));
        assert!(ObjectFormat::Elf.validate_for_arch(&elf, TargetArch::X86_64));
        assert!(!ObjectFormat::Elf.validate_for_arch(&elf, TargetArch::AArch64));
        assert!(!ObjectFormat::Coff.validate_object_header(&elf));
        assert!(!ObjectFormat::MachO.validate_object_header(&elf));

        let mut coff = vec![0u8; 20];
        coff[0..2].copy_from_slice(&0x8664u16.to_le_bytes());
        assert!(ObjectFormat::Coff.validate_object_header(&coff));
        assert!(ObjectFormat::Coff.validate_for_arch(&coff, TargetArch::X86_64));
        assert!(!ObjectFormat::Coff.validate_for_arch(&coff, TargetArch::AArch64));
        assert!(!ObjectFormat::Elf.validate_object_header(&coff));

        let mut macho = vec![0u8; 32];
        macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        macho[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes());
        assert!(ObjectFormat::MachO.validate_object_header(&macho));
        assert!(ObjectFormat::MachO.validate_for_arch(&macho, TargetArch::AArch64));
        assert!(!ObjectFormat::MachO.validate_for_arch(&macho, TargetArch::X86_64));
        assert!(!ObjectFormat::Elf.validate_object_header(&macho));

        assert!(!ObjectFormat::Elf.validate_object_header(b"CORRUPT!"));
    }
}
