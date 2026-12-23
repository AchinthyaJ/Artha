#![deny(unsafe_code)]

//! Source management, interning, diagnostics, resource limits, and (next)
//! lexing/parsing/arena AST for Artha.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Resource limits preventing stack overflow, OOM, or runaway error cascades
/// on pathological inputs (SPEC / ARCHITECTURE / Correction 6).
pub const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024; // 64 MiB per file
pub const MAX_TOKENS: usize = 8 * 1024 * 1024;
pub const MAX_PARSE_DEPTH: u32 = 256;
pub const MAX_ERRORS_PER_FILE: usize = 50;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub file: FileId,
    pub start: u32,
    pub end: u32,
}

impl Default for FileId {
    fn default() -> Self {
        FileId(0)
    }
}

impl Span {
    pub const fn new(file: FileId, start: u32, end: u32) -> Self {
        Span { file, start, end }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Symbol(pub u32);

/// Simple contiguous string interner backed by a single byte buffer and offset table.
#[derive(Default, Debug)]
pub struct Interner {
    bytes: String,
    spans: Vec<(u32, u32)>,
    map: HashMap<String, Symbol>,
}

impl Interner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn intern(&mut self, s: &str) -> Symbol {
        if let Some(&sym) = self.map.get(s) {
            return sym;
        }
        let start = u32::try_from(self.bytes.len()).expect("interner byte capacity exceeded");
        self.bytes.push_str(s);
        let end = u32::try_from(self.bytes.len()).expect("interner byte capacity exceeded");
        let id = u32::try_from(self.spans.len()).expect("interner symbol capacity exceeded");
        self.spans.push((start, end));
        let sym = Symbol(id);
        self.map.insert(s.to_owned(), sym);
        sym
    }

    pub fn get(&self, sym: Symbol) -> &str {
        let (start, end) = self.spans[sym.0 as usize];
        &self.bytes[start as usize..end as usize]
    }
}

#[derive(Debug)]
pub struct SourceFile {
    pub id: FileId,
    pub path: PathBuf,
    pub source: String,
    line_starts: Vec<u32>,
}

impl SourceFile {
    pub fn line_col(&self, byte_offset: u32) -> (u32, u32) {
        let idx = match self.line_starts.binary_search(&byte_offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts[idx];
        (idx as u32 + 1, byte_offset.saturating_sub(line_start) + 1)
    }
}

fn compute_line_starts(src: &str) -> Vec<u32> {
    let mut starts = vec![0u32];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            starts.push((i + 1) as u32);
        }
    }
    starts
}

#[derive(Default, Debug)]
pub struct SourceMap {
    files: Vec<SourceFile>,
    by_path: HashMap<PathBuf, FileId>,
}

impl SourceMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_source(&mut self, path: PathBuf, source: String) -> Result<FileId, String> {
        if source.len() > MAX_SOURCE_BYTES {
            return Err(format!(
                "source file '{}' exceeds MAX_SOURCE_BYTES ({} > {})",
                path.display(),
                source.len(),
                MAX_SOURCE_BYTES
            ));
        }
        if let Some(&existing) = self.by_path.get(&path) {
            return Ok(existing);
        }
        let id = FileId(u32::try_from(self.files.len()).map_err(|_| "too many source files")?);
        let line_starts = compute_line_starts(&source);
        self.by_path.insert(path.clone(), id);
        self.files.push(SourceFile {
            id,
            path,
            source,
            line_starts,
        });
        Ok(id)
    }

    pub fn load_file(&mut self, path: &Path) -> Result<FileId, String> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(&existing) = self.by_path.get(&canonical) {
            return Ok(existing);
        }
        let meta = std::fs::metadata(&canonical)
            .map_err(|e| format!("failed to stat '{}': {e}", path.display()))?;
        if meta.len() as usize > MAX_SOURCE_BYTES {
            return Err(format!(
                "source file '{}' exceeds MAX_SOURCE_BYTES ({} > {})",
                path.display(),
                meta.len(),
                MAX_SOURCE_BYTES
            ));
        }
        let source = std::fs::read_to_string(&canonical)
            .map_err(|e| format!("failed to read UTF-8 source '{}': {e}", path.display()))?;
        self.add_source(canonical, source)
    }

    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.0 as usize]
    }

    pub fn total_bytes(&self) -> usize {
        self.files.iter().map(|f| f.source.len()).sum()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    pub span: Span,
}

#[derive(Default, Debug)]
pub struct DiagSink {
    pub diagnostics: Vec<Diagnostic>,
    error_count: usize,
    truncated: bool,
}

impl DiagSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn error(&mut self, code: &'static str, message: impl Into<String>, span: Span) {
        if self.error_count >= MAX_ERRORS_PER_FILE {
            self.truncated = true;
            return;
        }
        self.error_count += 1;
        self.diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code,
            message: message.into(),
            span,
        });
    }

    pub fn has_errors(&self) -> bool {
        self.error_count > 0
    }

    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    pub fn render(&self, sources: &SourceMap) -> String {
        let mut out = String::new();
        for d in &self.diagnostics {
            let sev = match d.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            };
            let file = sources.file(d.span.file);
            let (line, col) = file.line_col(d.span.start);
            out.push_str(&format!(
                "{sev}[{}]: {}\n  --> {}:{line}:{col}\n",
                d.code,
                d.message,
                file.path.display()
            ));
        }
        if self.truncated {
            out.push_str("note: further errors suppressed (MAX_ERRORS_PER_FILE reached)\n");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interner_deduplicates_symbols() {
        let mut it = Interner::new();
        let a = it.intern("main");
        let b = it.intern("foo");
        let c = it.intern("main");
        assert_eq!(a, c);
        assert_ne!(a, b);
        assert_eq!(it.get(a), "main");
        assert_eq!(it.get(b), "foo");
    }

    #[test]
    fn source_map_line_col_and_cap() {
        let mut sm = SourceMap::new();
        let fid = sm
            .add_source(PathBuf::from("test.artha"), "fn main()\n{\n    return 0;\n}\n".into())
            .unwrap();
        let f = sm.file(fid);
        assert_eq!(f.line_col(0), (1, 1));
        assert_eq!(f.line_col(10), (2, 1));
        assert_eq!(f.line_col(16), (3, 5));

        let mut sink = DiagSink::new();
        for i in 0..(MAX_ERRORS_PER_FILE + 10) {
            sink.error("E0001", format!("err {i}"), Span::new(fid, 0, 1));
        }
        assert!(sink.is_truncated());
        assert_eq!(sink.diagnostics.len(), MAX_ERRORS_PER_FILE);
    }
}
