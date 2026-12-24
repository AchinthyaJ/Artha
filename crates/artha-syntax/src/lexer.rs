//! UTF-8 byte-slice SoA lexer with Python-style indentation tokens
//! (`Newline`, `Indent`, `Dedent` — ADR-016, ADR-005).
//!
//! Spaces-only indentation; rejects tabs cleanly; implicit line continuation
//! inside `(...)` and `[...]`; enforces `MAX_TOKENS`.

use crate::{DiagSink, FileId, Span, MAX_TOKENS};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TokenKind {
    // Indentation / layout (ADR-016)
    Newline,
    Indent,
    Dedent,

    // Identifiers & literals
    Ident,
    IntLit,
    FloatLit,
    StrLit,
    CharLit,

    // Keywords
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
    KwCase,
    KwDefault,
    KwImplements,
    KwTry,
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
    KwAnd,
    KwOr,
    KwNot,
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
    ColonColon,
    Dot,
    DotDot,
    DotDotEq,
    Arrow,
    FatArrow,
    Plus,
    PlusPlus,
    Minus,
    MinusMinus,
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

    fn last_kind(&self) -> Option<TokenKind> {
        self.kinds.last().copied()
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
        "case" => TokenKind::KwCase,
        "default" => TokenKind::KwDefault,
        "implements" => TokenKind::KwImplements,
        "try" => TokenKind::KwTry,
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
        "and" => TokenKind::KwAnd,
        "or" => TokenKind::KwOr,
        "not" => TokenKind::KwNot,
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

    let mut indent_stack: Vec<usize> = vec![0];
    let mut at_line_start = true;
    let mut bracket_depth: usize = 0;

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

        // Handle start-of-line indentation when not inside `(...)` or `[...]`.
        if at_line_start && bracket_depth == 0 {
            let line_start = i;
            let mut col = 0usize;
            while i < n {
                match bytes[i] {
                    b' ' => {
                        col += 1;
                        i += 1;
                    }
                    b'\t' => {
                        diags.error(
                            "E0003",
                            "tab indentation is disallowed; use 4 spaces (ADR-017)",
                            Span::new(file, i as u32, (i + 1) as u32),
                        );
                        col += 4;
                        i += 1;
                    }
                    b'\r' => {
                        i += 1;
                    }
                    _ => break,
                }
            }
            if i >= n {
                break;
            }
            // Blank line — stay at line start, don't emit Indent/Dedent!
            if bytes[i] == b'\n' {
                i += 1;
                continue;
            }
            // Comment-only line — skip without changing indentation!
            if bytes[i] == b'/' && i + 1 < n && (bytes[i + 1] == b'/' || bytes[i + 1] == b'*') {
                if bytes[i + 1] == b'/' {
                    i += 2;
                    while i < n && bytes[i] != b'\n' {
                        i += 1;
                    }
                    if i < n {
                        i += 1;
                    }
                    continue;
                } else {
                    let cstart = i;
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
                            Span::new(file, cstart as u32, i as u32),
                        );
                    }
                    continue;
                }
            }

            let cur = *indent_stack.last().unwrap();
            if col > cur {
                indent_stack.push(col);
                out.push(TokenKind::Indent, line_start, i);
            } else if col < cur {
                while col < *indent_stack.last().unwrap() {
                    indent_stack.pop();
                    out.push(TokenKind::Dedent, line_start, i);
                }
                if col != *indent_stack.last().unwrap() {
                    diags.error(
                        "E0004",
                        "inconsistent dedent level",
                        Span::new(file, line_start as u32, i as u32),
                    );
                }
            }
            at_line_start = false;
        }

        let b = bytes[i];
        if matches!(b, b' ' | b'\t' | b'\r') {
            i += 1;
            continue;
        }
        if b == b'\n' {
            i += 1;
            if bracket_depth == 0 {
                if !matches!(
                    out.last_kind(),
                    None | Some(TokenKind::Newline | TokenKind::Indent | TokenKind::Dedent)
                ) {
                    out.push(TokenKind::Newline, i - 1, i);
                }
                at_line_start = true;
            }
            continue;
        }

        // Comments mid-line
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
            out.push(keyword_kind(&source[start..i]), start, i);
            continue;
        }

        // Numeric literals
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
                diags.error("E0004", "unterminated string literal", Span::new(file, start as u32, i as u32));
            }
            out.push(TokenKind::StrLit, start, i);
            continue;
        }

        // Char literal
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
                diags.error("E0005", "unterminated character literal", Span::new(file, start as u32, i as u32));
            }
            out.push(TokenKind::CharLit, start, i);
            continue;
        }

        let start = i;
        let next = if i + 1 < n { bytes[i + 1] } else { 0 };
        let next2 = if i + 2 < n { bytes[i + 2] } else { 0 };

        let (kind, len) = match b {
            b'(' => {
                bracket_depth += 1;
                (TokenKind::LParen, 1)
            }
            b')' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                (TokenKind::RParen, 1)
            }
            b'[' => {
                bracket_depth += 1;
                (TokenKind::LBracket, 1)
            }
            b']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                (TokenKind::RBracket, 1)
            }
            b'{' => {
                bracket_depth += 1;
                (TokenKind::LBrace, 1)
            }
            b'}' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                (TokenKind::RBrace, 1)
            }
            b',' => (TokenKind::Comma, 1),
            b';' => (TokenKind::Semicolon, 1),
            b'?' => (TokenKind::Question, 1),
            b'#' => (TokenKind::Hash, 1),
            b'~' => (TokenKind::Tilde, 1),
            b':' => if next == b':' { (TokenKind::ColonColon, 2) } else { (TokenKind::Colon, 1) },
            b'.' => {
                if next == b'.' && next2 == b'=' {
                    (TokenKind::DotDotEq, 3)
                } else if next == b'.' {
                    (TokenKind::DotDot, 2)
                } else {
                    (TokenKind::Dot, 1)
                }
            }
            b'+' => {
                if next == b'+' {
                    (TokenKind::PlusPlus, 2)
                } else if next == b'=' {
                    (TokenKind::PlusEq, 2)
                } else {
                    (TokenKind::Plus, 1)
                }
            }
            b'-' => {
                if next == b'>' {
                    (TokenKind::Arrow, 2)
                } else if next == b'-' {
                    (TokenKind::MinusMinus, 2)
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

    if !matches!(
        out.last_kind(),
        None | Some(TokenKind::Newline | TokenKind::Indent | TokenKind::Dedent)
    ) {
        out.push(TokenKind::Newline, n, n);
    }
    while indent_stack.len() > 1 {
        indent_stack.pop();
        out.push(TokenKind::Dedent, n, n);
    }
    out.push(TokenKind::Eof, n, n);
    out
}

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
        let ok = match radix {
            2 => matches!(b, b'0' | b'1' | b'_'),
            8 => matches!(b, b'0'..=b'7' | b'_'),
            10 => matches!(b, b'0'..=b'9' | b'_'),
            16 => b.is_ascii_hexdigit() || *b == b'_',
            _ => false,
        };
        if !ok {
            split = body_start + idx;
            break;
        }
    }
    let digits = &raw[body_start..split];
    let suffix = if split < raw.len() { Some(&raw[split..]) } else { None };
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
                b'{' => out.push(b'{'),
                b'}' => out.push(b'}'),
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
        } else if (bytes[i] == b'{' || bytes[i] == b'}') && i + 1 < bytes.len() && bytes[i + 1] == bytes[i] {
            out.push(bytes[i]);
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

pub fn decode_char_literal(raw: &str) -> Result<char, String> {
    let inner = raw
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .ok_or_else(|| "malformed character literal".to_owned())?;
    let mut chars = inner.chars();
    let ch = match chars.next() {
        Some('\\') => match chars.next() {
            Some('n') => '\n',
            Some('r') => '\r',
            Some('t') => '\t',
            Some('0') => '\0',
            Some('\\') => '\\',
            Some('\'') => '\'',
            Some('"') => '"',
            Some(o) => return Err(format!("unknown escape '\\{o}' in character literal")),
            None => return Err("incomplete escape in character literal".to_owned()),
        },
        Some(c) => c,
        None => return Err("empty character literal".to_owned()),
    };
    if chars.next().is_some() {
        return Err("character literal must contain exactly one character".to_owned());
    }
    Ok(ch)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RawInterpPart {
    Lit(Vec<u8>),
    Expr(std::ops::Range<usize>),
}

/// Splits a raw quoted string literal into literal segments and `{expr}` chunks.
/// Returns `Ok(None)` when the string has no interpolation expressions.
pub fn split_interp_str(raw: &str) -> Result<Option<Vec<RawInterpPart>>, String> {
    let inner = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or_else(|| "malformed string literal".to_owned())?;
    if !inner.contains('{') {
        return Ok(None);
    }
    let bytes = inner.as_bytes();
    let mut parts = Vec::new();
    let mut lit = Vec::new();
    let mut i = 0usize;
    let mut has_expr = false;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'"' => lit.push(b'"'),
                b'\'' => lit.push(b'\''),
                b'\\' => lit.push(b'\\'),
                b'n' => lit.push(b'\n'),
                b'r' => lit.push(b'\r'),
                b't' => lit.push(b'\t'),
                b'0' => lit.push(0),
                b'{' => lit.push(b'{'),
                b'}' => lit.push(b'}'),
                b'x' => {
                    if i + 2 >= bytes.len() {
                        return Err("incomplete \\x escape".to_owned());
                    }
                    let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                        .map_err(|_| "invalid \\x escape".to_owned())?;
                    let val = u8::from_str_radix(hex, 16)
                        .map_err(|_| format!("invalid hex escape \\x{hex}"))?;
                    lit.push(val);
                    i += 2;
                }
                other => return Err(format!("unknown escape '\\{}'", other as char)),
            }
            i += 1;
        } else if bytes[i] == b'{' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            lit.push(b'{');
            i += 2;
        } else if bytes[i] == b'}' && i + 1 < bytes.len() && bytes[i + 1] == b'}' {
            lit.push(b'}');
            i += 2;
        } else if bytes[i] == b'{' {
            has_expr = true;
            if !lit.is_empty() {
                parts.push(RawInterpPart::Lit(std::mem::take(&mut lit)));
            }
            i += 1;
            let start = i;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                match bytes[i] {
                    b'"' => {
                        i += 1;
                        while i < bytes.len() {
                            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                                i += 2;
                                continue;
                            }
                            if bytes[i] == b'"' {
                                i += 1;
                                break;
                            }
                            i += 1;
                        }
                        continue;
                    }
                    b'\'' => {
                        i += 1;
                        while i < bytes.len() {
                            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                                i += 2;
                                continue;
                            }
                            if bytes[i] == b'\'' {
                                i += 1;
                                break;
                            }
                            i += 1;
                        }
                        continue;
                    }
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ => {}
                }
                if depth > 0 {
                    i += 1;
                }
            }
            if depth != 0 {
                return Err("unclosed `{` in string interpolation (use `{{` for a literal brace)".to_owned());
            }
            let untrimmed = &inner[start..i];
            let expr_src = untrimmed.trim();
            if expr_src.is_empty() {
                return Err("empty `{}` in string interpolation".to_owned());
            }
            // Include the opening quote and skip whitespace after the brace.
            let offset = 1 + start + untrimmed.len() - untrimmed.trim_start().len();
            parts.push(RawInterpPart::Expr(offset..offset + expr_src.len()));
            i += 1;
        } else {
            lit.push(bytes[i]);
            i += 1;
        }
    }
    if !has_expr {
        return Ok(None);
    }
    if !lit.is_empty() {
        parts.push(RawInterpPart::Lit(lit));
    }
    Ok(Some(parts))
}
