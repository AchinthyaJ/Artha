//! UTF-8 byte-slice SoA lexer (ADR-005, ADR-007).
//!
//! Zero `Vec<char>`, zero per-token `String` clones, never drops invalid bytes,
//! and enforces `MAX_TOKENS` cleanly via diagnostics.

use crate::{DiagSink, FileId, Span, MAX_TOKENS};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TokenKind {
    // Identifiers & literals
    Ident,
    IntLit,
    FloatLit,
    StrLit,
    CharLit,

    // Keywords (ADR-006, ADR-007)
    KwFn,
    KwLet,
    KwMut,
    KwInout,
    KwSink,
    KwMove,
    KwConst,
    KwType,
    KwStruct,
    KwEnum,
    KwInterface,
    KwImpl,
    KwIf,
    KwElif,
    KwElse,
    KwMatch,
    KwWhile,
    KwFor,
    KwIn,
    KwLoop,
    KwBreak,
    KwContinue,
    KwReturn,
    KwImport,
    KwPub,
    KwAs,
    KwTrue,
    KwFalse,
    KwUnsafe,
    KwExtern,
    KwWhere,
    KwSelfUpper,
    KwSelfLower,

    // Delimiters
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,

    // Punctuation / Operators
    Comma,
    Semicolon,
    Colon,
    ColonColon, // `::` for `::[T]` (ADR-007)
    Dot,
    DotDot,
    DotDotEq,
    Arrow,    // `->`
    FatArrow, // `=>`
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Amp,
    Pipe,
    Caret,
    Bang,
    Tilde,
    Hash,
    Question,
    Eq,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    LtLt,
    GtGt,
    AmpAmp,
    PipePipe,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    AmpEq,
    PipeEq,
    CaretEq,
    LtLtEq,
    GtGtEq,

    Eof,
}

/// Struct-of-arrays token stream (~7 bytes/token on the common path).
#[derive(Debug, Default)]
pub struct TokenStream {
    pub kinds: Vec<TokenKind>,
    pub starts: Vec<u32>,
    pub lens: Vec<u32>,
    pub file: FileId,
}

impl TokenStream {
    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    pub fn kind(&self, idx: usize) -> TokenKind {
        self.kinds[idx]
    }

    pub fn span(&self, idx: usize) -> Span {
        let start = self.starts[idx];
        Span::new(self.file, start, start + self.lens[idx])
    }

    pub fn text<'a>(&self, idx: usize, src: &'a str) -> &'a str {
        let s = self.starts[idx] as usize;
        let e = s + self.lens[idx] as usize;
        &src[s..e]
    }

    fn push(&mut self, kind: TokenKind, start: usize, end: usize) {
        self.kinds.push(kind);
        self.starts.push(start as u32);
        self.lens.push((end - start) as u32);
    }
}

fn keyword_kind(word: &str) -> TokenKind {
    match word {
        "fn" => TokenKind::KwFn,
        "let" => TokenKind::KwLet,
        "mut" => TokenKind::KwMut,
        "inout" => TokenKind::KwInout,
        "sink" => TokenKind::KwSink,
        "move" => TokenKind::KwMove,
        "const" => TokenKind::KwConst,
        "type" => TokenKind::KwType,
        "struct" => TokenKind::KwStruct,
        "enum" => TokenKind::KwEnum,
        "interface" => TokenKind::KwInterface,
        "impl" => TokenKind::KwImpl,
        "if" => TokenKind::KwIf,
        "elif" => TokenKind::KwElif,
        "else" => TokenKind::KwElse,
        "match" => TokenKind::KwMatch,
        "while" => TokenKind::KwWhile,
        "for" => TokenKind::KwFor,
        "in" => TokenKind::KwIn,
        "loop" => TokenKind::KwLoop,
        "break" => TokenKind::KwBreak,
        "continue" => TokenKind::KwContinue,
        "return" => TokenKind::KwReturn,
        "import" => TokenKind::KwImport,
        "pub" => TokenKind::KwPub,
        "as" => TokenKind::KwAs,
        "true" => TokenKind::KwTrue,
        "false" => TokenKind::KwFalse,
        "unsafe" => TokenKind::KwUnsafe,
        "extern" => TokenKind::KwExtern,
        "where" => TokenKind::KwWhere,
        "Self" => TokenKind::KwSelfUpper,
        "self" => TokenKind::KwSelfLower,
        _ => TokenKind::Ident,
    }
}

#[inline]
fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

#[inline]
fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub fn lex(file: FileId, source: &str, diags: &mut DiagSink) -> TokenStream {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut out = TokenStream {
        kinds: Vec::with_capacity(n / 4 + 8),
        starts: Vec::with_capacity(n / 4 + 8),
        lens: Vec::with_capacity(n / 4 + 8),
        file,
    };

    let mut i = 0usize;
    while i < n {
        if out.kinds.len() >= MAX_TOKENS {
            diags.error(
                "E0002",
                format!("token limit exceeded (MAX_TOKENS = {MAX_TOKENS})"),
                Span::new(file, i as u32, n as u32),
            );
            break;
        }

        let b = bytes[i];
        // Fast-path whitespace
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
            continue;
        }

        // Comments
        if b == b'/' && i + 1 < n {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            } else if bytes[i + 1] == b'*' {
                let start = i;
                i += 2;
                let mut depth = 1u32;
                while i < n && depth > 0 {
                    if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && i + 1 < n && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                if depth > 0 {
                    diags.error(
                        "E0003",
                        "unterminated block comment",
                        Span::new(file, start as u32, i as u32),
                    );
                }
                continue;
            }
        }

        // Identifiers & keywords
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < n && is_ident_cont(bytes[i]) {
                i += 1;
            }
            let kind = keyword_kind(&source[start..i]);
            out.push(kind, start, i);
            continue;
        }

        // Numeric literals (int & float)
        if b.is_ascii_digit() {
            let start = i;
            let mut is_float = false;
            if b == b'0' && i + 1 < n && matches!(bytes[i + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
            {
                i += 2;
                while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                out.push(TokenKind::IntLit, start, i);
                continue;
            }
            while i < n && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
            if i + 1 < n && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                is_float = true;
                i += 1;
                while i < n && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            if i < n && matches!(bytes[i], b'e' | b'E') {
                is_float = true;
                i += 1;
                if i < n && matches!(bytes[i], b'+' | b'-') {
                    i += 1;
                }
                while i < n && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            // Optional type suffix (`i32`, `u64`, `f32`, ...)
            if i < n && is_ident_start(bytes[i]) {
                let suf_start = i;
                while i < n && is_ident_cont(bytes[i]) {
                    i += 1;
                }
                if &source[suf_start..i] == "f32" || &source[suf_start..i] == "f64" {
                    is_float = true;
                }
            }
            out.push(if is_float { TokenKind::FloatLit } else { TokenKind::IntLit }, start, i);
            continue;
        }

        // String literal
        if b == b'"' {
            let start = i;
            i += 1;
            let mut closed = false;
            while i < n {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                diags.error(
                    "E0004",
                    "unterminated string literal",
                    Span::new(file, start as u32, i as u32),
                );
            }
            out.push(TokenKind::StrLit, start, i);
            continue;
        }

        // Char literal (no lifetime ticks under ADR-006 Option B!)
        if b == b'\'' {
            let start = i;
            i += 1;
            let mut closed = false;
            while i < n {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' {
                    i += 1;
                    closed = true;
                    break;
                }
                if bytes[i] == b'\n' {
                    break;
                }
                i += 1;
            }
            if !closed {
                diags.error(
                    "E0005",
                    "unterminated character literal",
                    Span::new(file, start as u32, i as u32),
                );
            }
            out.push(TokenKind::CharLit, start, i);
            continue;
        }

        let start = i;
        let next = if i + 1 < n { bytes[i + 1] } else { 0 };
        let next2 = if i + 2 < n { bytes[i + 2] } else { 0 };

        let (kind, len) = match b {
            b'(' => (TokenKind::LParen, 1),
            b')' => (TokenKind::RParen, 1),
            b'{' => (TokenKind::LBrace, 1),
            b'}' => (TokenKind::RBrace, 1),
            b'[' => (TokenKind::LBracket, 1),
            b']' => (TokenKind::RBracket, 1),
            b',' => (TokenKind::Comma, 1),
            b';' => (TokenKind::Semicolon, 1),
            b'?' => (TokenKind::Question, 1),
            b'#' => (TokenKind::Hash, 1),
            b'~' => (TokenKind::Tilde, 1),
            b':' => {
                if next == b':' {
                    (TokenKind::ColonColon, 2)
                } else {
                    (TokenKind::Colon, 1)
                }
            }
            b'.' => {
                if next == b'.' && next2 == b'=' {
                    (TokenKind::DotDotEq, 3)
                } else if next == b'.' {
                    (TokenKind::DotDot, 2)
                } else {
                    (TokenKind::Dot, 1)
                }
            }
            b'+' => if next == b'=' { (TokenKind::PlusEq, 2) } else { (TokenKind::Plus, 1) },
            b'-' => {
                if next == b'>' {
                    (TokenKind::Arrow, 2)
                } else if next == b'=' {
                    (TokenKind::MinusEq, 2)
                } else {
                    (TokenKind::Minus, 1)
                }
            }
            b'*' => if next == b'=' { (TokenKind::StarEq, 2) } else { (TokenKind::Star, 1) },
            b'/' => if next == b'=' { (TokenKind::SlashEq, 2) } else { (TokenKind::Slash, 1) },
            b'%' => if next == b'=' { (TokenKind::PercentEq, 2) } else { (TokenKind::Percent, 1) },
            b'^' => if next == b'=' { (TokenKind::CaretEq, 2) } else { (TokenKind::Caret, 1) },
            b'=' => {
                if next == b'=' {
                    (TokenKind::EqEq, 2)
                } else if next == b'>' {
                    (TokenKind::FatArrow, 2)
                } else {
                    (TokenKind::Eq, 1)
                }
            }
            b'!' => if next == b'=' { (TokenKind::BangEq, 2) } else { (TokenKind::Bang, 1) },
            b'<' => {
                if next == b'<' && next2 == b'=' {
                    (TokenKind::LtLtEq, 3)
                } else if next == b'<' {
                    (TokenKind::LtLt, 2)
                } else if next == b'=' {
                    (TokenKind::LtEq, 2)
                } else {
                    (TokenKind::Lt, 1)
                }
            }
            b'>' => {
                if next == b'>' && next2 == b'=' {
                    (TokenKind::GtGtEq, 3)
                } else if next == b'>' {
                    (TokenKind::GtGt, 2)
                } else if next == b'=' {
                    (TokenKind::GtEq, 2)
                } else {
                    (TokenKind::Gt, 1)
                }
            }
            b'&' => {
                if next == b'&' {
                    (TokenKind::AmpAmp, 2)
                } else if next == b'=' {
                    (TokenKind::AmpEq, 2)
                } else {
                    (TokenKind::Amp, 1)
                }
            }
            b'|' => {
                if next == b'|' {
                    (TokenKind::PipePipe, 2)
                } else if next == b'=' {
                    (TokenKind::PipeEq, 2)
                } else {
                    (TokenKind::Pipe, 1)
                }
            }
            _ => {
                // Advance full UTF-8 character without panicking or silently dropping.
                let ch_len = source[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                diags.error(
                    "E0001",
                    format!("unexpected character {:?}", &source[i..i + ch_len]),
                    Span::new(file, i as u32, (i + ch_len) as u32),
                );
                i += ch_len;
                continue;
            }
        };
        i += len;
        out.push(kind, start, i);
    }

    out.push(TokenKind::Eof, n, n);
    out
}

/// Decodes an integer literal slice (base prefix, `_` separators, optional suffix).
pub fn decode_int_literal(raw: &str) -> Result<(u128, Option<&str>), String> {
    let bytes = raw.as_bytes();
    let (radix, body_start) = if bytes.len() >= 2 && bytes[0] == b'0' {
        match bytes[1] {
            b'x' | b'X' => (16u32, 2),
            b'b' | b'B' => (2u32, 2),
            b'o' | b'O' => (8u32, 2),
            _ => (10u32, 0),
        }
    } else {
        (10u32, 0)
    };

    let mut split = raw.len();
    for (idx, b) in bytes[body_start..].iter().enumerate() {
        let is_valid = match radix {
            2 => matches!(b, b'0' | b'1' | b'_'),
            8 => matches!(b, b'0'..=b'7' | b'_'),
            10 => matches!(b, b'0'..=b'9' | b'_'),
            16 => b.is_ascii_hexdigit() || *b == b'_',
            _ => false,
        };
        if !is_valid {
            split = body_start + idx;
            break;
        }
    }

    let digits = &raw[body_start..split];
    let suffix = if split < raw.len() {
        Some(&raw[split..])
    } else {
        None
    };

    let mut acc: u128 = 0;
    let mut saw_digit = false;
    for b in digits.bytes() {
        if b == b'_' {
            continue;
        }
        saw_digit = true;
        let d = (b as char)
            .to_digit(radix)
            .ok_or_else(|| format!("invalid digit '{}' in base-{radix} literal", b as char))?;
        acc = acc
            .checked_mul(radix as u128)
            .and_then(|v| v.checked_add(d as u128))
            .ok_or_else(|| format!("integer literal '{raw}' overflows u128"))?;
    }
    if !saw_digit {
        return Err(format!("integer literal '{raw}' contains no digits"));
    }
    Ok((acc, suffix))
}

/// Decodes a string literal (including surrounding quotes) into raw UTF-8 bytes.
pub fn decode_str_literal(raw: &str) -> Result<Vec<u8>, String> {
    let inner = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or_else(|| "malformed string literal".to_owned())?;
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i >= bytes.len() {
                return Err("trailing backslash in string literal".to_owned());
            }
            match bytes[i] {
                b'"' => out.push(b'"'),
                b'\'' => out.push(b'\''),
                b'\\' => out.push(b'\\'),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'0' => out.push(0),
                b'x' => {
                    if i + 2 >= bytes.len() {
                        return Err("incomplete \\x escape".to_owned());
                    }
                    let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                        .map_err(|_| "invalid \\x escape".to_owned())?;
                    let val = u8::from_str_radix(hex, 16)
                        .map_err(|_| format!("invalid hex escape \\x{hex}"))?;
                    out.push(val);
                    i += 2;
                }
                other => return Err(format!("unknown escape '\\{}'", other as char)),
            }
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}
