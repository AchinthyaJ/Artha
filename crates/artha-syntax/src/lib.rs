#![deny(unsafe_code)]

//! Source management, interning, diagnostics, resource limits, lexer,
//! arena AST, and bounded-recursion parser for Artha.

pub mod ast;
pub mod lexer;
pub mod parser;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Resource limits preventing stack overflow, OOM, or runaway error cascades
/// on pathological inputs (SPEC / ARCHITECTURE / Correction 6).
pub const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_TOKENS: usize = 8 * 1024 * 1024;
pub const MAX_PARSE_DEPTH: u32 = 256;
pub const MAX_ERRORS_PER_FILE: usize = 50;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct FileId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub file: FileId,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const fn new(file: FileId, start: u32, end: u32) -> Self {
        Span { file, start, end }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Symbol(pub u32);

#[derive(Default, Debug)]
pub struct Interner {
    bytes: String,
    spans: Vec<(u32, u32)>,
    map: HashMap<String, Symbol>,
    parsing_builtin: bool,
}

impl Interner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lookup(&self, name: &str) -> Option<Symbol> {
        self.map.get(name).copied()
    }

    pub fn intern(&mut self, s: &str) -> Symbol {
        // Private prelude symbols cannot be spelled by user code, even in
        // interpolation expressions or when importing a same-named module.
        let private;
        let s = if self.parsing_builtin && s.starts_with("__") {
            private = format!("${}", &s[2..]);
            &private[..]
        } else {
            s
        };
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
    pub title: Option<String>,
    pub message: String,
    pub hint: Option<String>,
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
            title: None,
            message: message.into(),
            hint: None,
            span,
        });
    }

    /// Emits a human-readable diagnostic (ADR-017 §23): title, plain-English why, and fix hint.
    pub fn rich(
        &mut self,
        code: &'static str,
        title: impl Into<String>,
        why: impl Into<String>,
        hint: Option<String>,
        span: Span,
    ) {
        if self.error_count >= MAX_ERRORS_PER_FILE {
            self.truncated = true;
            return;
        }
        self.error_count += 1;
        self.diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code,
            title: Some(title.into()),
            message: why.into(),
            hint,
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
        self.render_with_opts(sources, false, false)
    }

    pub fn render_with_opts(&self, sources: &SourceMap, verbose: bool, json: bool) -> String {
        let mut out = String::new();
        if json {
            for d in &self.diagnostics {
                let file = sources.file(d.span.file);
                let (line, col) = file.line_col(d.span.start);
                let (_, end_col) = file.line_col(d.span.end.max(d.span.start));
                let sev = match d.severity {
                    Severity::Error => "error",
                    Severity::Warning => "warning",
                };
                let title = d.title.as_deref().unwrap_or(&d.message);
                let hint_json = match &d.hint {
                    Some(h) => format!("\"{}\"", json_escape(h)),
                    None => "null".to_owned(),
                };
                out.push_str(&format!(
                    "{{\"severity\":\"{sev}\",\"code\":\"{}\",\"title\":\"{}\",\"message\":\"{}\",\"hint\":{hint_json},\"file\":\"{}\",\"line\":{line},\"col\":{col},\"end_col\":{end_col}}}\n",
                    d.code,
                    json_escape(title),
                    json_escape(&d.message),
                    json_escape(&file.path.display().to_string()),
                ));
            }
            return out;
        }

        for d in &self.diagnostics {
            let sev = match d.severity {
                Severity::Error => "Error",
                Severity::Warning => "Warning",
            };
            let file = sources.file(d.span.file);
            let (line, col) = file.line_col(d.span.start);
            let line_str = file
                .source
                .lines()
                .nth(line.saturating_sub(1) as usize)
                .unwrap_or("");
            let caret_len = d
                .span
                .end
                .saturating_sub(d.span.start)
                .max(1)
                .min(line_str.len().saturating_sub(col.saturating_sub(1) as usize).max(1) as u32)
                as usize;
            let pad = " ".repeat(col.saturating_sub(1) as usize);
            let carets = "^".repeat(caret_len);

            if let Some(title) = &d.title {
                if verbose {
                    out.push_str(&format!("{sev} [{}]: {title}\n", d.code));
                    out.push_str(&format!("  --> {}:{line}:{col}\n", file.path.display()));
                } else {
                    out.push_str(&format!("{sev}: {title}\n"));
                }
                if !line_str.is_empty() {
                    out.push_str(&format!("\n  {line_str}\n  {pad}{carets}\n"));
                }
                out.push_str(&format!("\n{}\n", d.message));
                if let Some(hint) = &d.hint {
                    out.push_str(&format!("\nTry: {hint}\n"));
                }
                out.push('\n');
            } else {
                if verbose {
                    out.push_str(&format!(
                        "{sev} [{}]: {}\n  --> {}:{line}:{col}\n",
                        d.code,
                        d.message,
                        file.path.display()
                    ));
                } else {
                    out.push_str(&format!("{sev}: {}\n", d.message));
                }
                if !line_str.is_empty() {
                    out.push_str(&format!("\n  {line_str}\n  {pad}{carets}\n"));
                }
                if let Some(hint) = &d.hint {
                    out.push_str(&format!("\nTry: {hint}\n"));
                }
                if !verbose {
                    out.push_str(&format!("  --> {}:{line}:{col}\n", file.path.display()));
                }
            }
        }
        if self.truncated {
            out.push_str("Note: further errors suppressed (MAX_ERRORS_PER_FILE reached)\n");
        }
        out
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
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
    }

    #[test]
    fn lexer_handles_coloncolon_and_rejects_bad_chars() {
        let mut diags = DiagSink::new();
        let toks = lexer::lex(FileId(0), "foo::[i32] @ /* a /* b */ c */ \"ok\"", &mut diags);
        assert!(diags.has_errors());
        assert_eq!(diags.diagnostics[0].code, "E0001");
        assert_eq!(toks.kind(1), lexer::TokenKind::ColonColon);
        assert_eq!(toks.kind(2), lexer::TokenKind::LBracket);
    }

    #[test]
    fn parser_bounds_deep_nesting_without_stack_overflow() {
        let depth = (MAX_PARSE_DEPTH as usize) + 50;
        let mut src = String::from("fn int main():\n    return ");
        src.extend(std::iter::repeat('(').take(depth));
        src.push('1');
        src.extend(std::iter::repeat(')').take(depth));
        src.push('\n');
        let mut diags = DiagSink::new();
        let mut interner = Interner::new();
        let toks = lexer::lex(FileId(0), &src, &mut diags);
        let _ast = parser::parse(&toks, &src, &mut interner, &mut diags);
        assert!(diags.has_errors());
        assert!(diags.diagnostics.iter().any(|d| d.code == "E0011"));
    }

    #[test]
    fn parser_v02_syntax_and_rejections() {
        let mut diags = DiagSink::new();
        let mut it = Interner::new();
        let ok = r#"import artha.core
import engine.graphics as gfx

type BlockID = u16
const int MAX_SIZE = 1024

struct Player:
    str name
    int health = 100
    float x:f32 = 0.0

    fn heal(inout self, int amount):
        self.health += amount

fn int main():
    int a = 10
    int b:i8 = 20
    int[5] arr = [1, 2, 3, 4, 5]
    int[] vec = [1, 2, 3]
    int[16][16][16] chunk
    if(a > 0 and not false):
        a++
    for i in (10, i += 2):
        output("i={i}")
    for j in (5, 0, j--):
        output(j)
    match(a):
        case 11:
            output("ok")
        default:
            output("no")
    return 0
"#;
        let toks = lexer::lex(FileId(0), ok, &mut diags);
        let ast = parser::parse(&toks, ok, &mut it, &mut diags);
        assert!(!diags.has_errors(), "unexpected errors: {:?}", diags.diagnostics);
        assert_eq!(ast.imports.len(), 2);
        assert_eq!(ast.type_aliases.len(), 1);
        assert_eq!(ast.consts.len(), 1);
        assert_eq!(ast.structs.len(), 1);
        assert_eq!(ast.structs[0].fields.len(), 3);
        assert_eq!(ast.structs[0].methods.len(), 1);

        let mut tab_diags = DiagSink::new();
        let tab = "fn int main():\n\treturn 0\n";
        let _ = lexer::lex(FileId(0), tab, &mut tab_diags);
        assert!(tab_diags.diagnostics.iter().any(|d| d.code == "E0003"));

        let mut old_diags = DiagSink::new();
        let bad = "fn main() -> i32:\n    let x = 1\n    for i in 0..5:\n        return 0\n";
        let btoks = lexer::lex(FileId(0), bad, &mut old_diags);
        let _ast = parser::parse(&btoks, bad, &mut it, &mut old_diags);
        assert!(old_diags.has_errors());
        assert!(old_diags.diagnostics.iter().any(|d| d.code == "E0014"));

        // Verify human-readable rendering format (ADR-017 §23)
        let mut sm = SourceMap::new();
        let fid = sm.add_source(PathBuf::from("demo.artha"), "int x:f32 = 10\n".into()).unwrap();
        let mut ds = DiagSink::new();
        ds.rich(
            "E0308",
            "Incompatible data types",
            "int requires an integer type, but f32 is a floating-point type.",
            Some("int x:i32 = 10".into()),
            Span::new(fid, 6, 9),
        );
        let plain = ds.render(&sm);
        assert!(plain.contains("Error: Incompatible data types"));
        assert!(plain.contains("^^^"));
        assert!(plain.contains("Try: int x:i32 = 10"));
        assert!(!plain.contains("E0308"), "plain output should hide internal code");
        assert!(ds.render_with_opts(&sm, true, false).contains("E0308"));
        assert!(ds.render_with_opts(&sm, false, true).contains("\"code\":\"E0308\""));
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
