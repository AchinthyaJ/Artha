#![deny(unsafe_code)]

//! Semantic analysis: name resolution, type interning/checking, HIR, and
//! MVS Option B safety analysis (ADR-006).

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ParamModeFlags(pub u8);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ParamMode {
    Let,
    Inout,
    Sink,
}

/// Compact per-type property bitfield enabling O(1) Copy/escape/drop/UnsafeCell checks.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct TypeFlags(pub u8);

impl TypeFlags {
    pub const IS_COPY: u8 = 1 << 0;
    pub const IS_NON_ESCAPING: u8 = 1 << 1;
    pub const NEEDS_DROP: u8 = 1 << 2;
    pub const CONTAINS_UNSAFE_CELL: u8 = 1 << 3;
    pub const IS_ZST: u8 = 1 << 4;
    pub const HAS_INFER: u8 = 1 << 5;

    pub const fn has(self, bit: u8) -> bool {
        (self.0 & bit) != 0
    }
}
