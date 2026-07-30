#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Identifier(String),
    Dot,
    LeftParen,
    RightParen,
    String(String),
    Equals,
    Number(i64),
    Comma,
    If,
    Else,
    Elif,
    RightBrace,
    LeftBrace,

    Plus,
    Minus,
    Star,
    Slash,

    EqualEqual,
    BangEqual,

    Greater,
    GreaterEqual,

    Less,
    LessEqual,

    While,
    For,
    Break,
    Continue,
    In,
    Fn,
    Ans,

    Import,
    Namespace,
    As,
    Class,
    LeftBracket,
    RightBracket,
    Semicolon,
}

#[derive(Clone, Debug)]
pub struct SpannedToken {
    pub token: Token,
    pub line: usize,
    pub col: usize,
}

pub fn lex(source: &str) -> Vec<SpannedToken> {
    let mut tokens = Vec::new();
    let mut identifier = String::new();
    let mut id_start_line = 1;
    let mut id_start_col = 1;

    let mut string = String::new();
    let mut str_start_line = 1;
    let mut str_start_col = 1;
    let mut in_string = false;

    let chars: Vec<char> = source.chars().collect();
    let mut current = 0;
    let mut line = 1;
    let mut col = 1;

    let match_keyword = |s: &str| match s {
        "if" => Token::If,
        "else" => Token::Else,
        "elif" => Token::Elif,
        "while" => Token::While,
        "for" => Token::For,
        "break" => Token::Break,
        "continue" => Token::Continue,
        "in" => Token::In,
        "fn" => Token::Fn,
        "ans" => Token::Ans,
        "return" => Token::Ans,
        "import" => Token::Import,
        "namespace" => Token::Namespace,
        "as" => Token::As,
        "class" => Token::Class,
        _ => Token::Identifier(s.to_string()),
    };

    while current < chars.len() {
        let ch = chars[current];

        if in_string {
            if ch == '\\' && current + 1 < chars.len() {
                let next_ch = chars[current + 1];
                match next_ch {
                    '"' => string.push('"'),
                    'n' => string.push('\n'),
                    't' => string.push('\t'),
                    '\\' => string.push('\\'),
                    other => {
                        string.push('\\');
                        string.push(other);
                    }
                }
                current += 2;
                col += 2;
                continue;
            } else if ch == '"' {
                tokens.push(SpannedToken {
                    token: Token::String(string.clone()),
                    line: str_start_line,
                    col: str_start_col,
                });
                string.clear();
                in_string = false;
            } else {
                string.push(ch);
            }
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            current += 1;
            continue;
        }

        // Identifiers: letters, digits (if not start), and underscores
        if (identifier.is_empty() && (ch.is_alphabetic() || ch == '_')) || (!identifier.is_empty() && (ch.is_alphanumeric() || ch == '_')) {
            if identifier.is_empty() {
                id_start_line = line;
                id_start_col = col;
            }
            identifier.push(ch);
            current += 1;
            col += 1;
            continue;
        }


        // Numbers
        if ch.is_ascii_digit() {
            if !identifier.is_empty() {
                tokens.push(SpannedToken {
                    token: match_keyword(&identifier),
                    line: id_start_line,
                    col: id_start_col,
                });
                identifier.clear();
            }
            let num_start_line = line;
            let num_start_col = col;
            let mut number = String::new();
            while current < chars.len() && chars[current].is_ascii_digit() {
                number.push(chars[current]);
                current += 1;
                col += 1;
            }
            tokens.push(SpannedToken {
                token: Token::Number(number.parse::<i64>().unwrap()),
                line: num_start_line,
                col: num_start_col,
            });
            continue;
        }

        // Flush identifier
        if !identifier.is_empty() {
            tokens.push(SpannedToken {
                token: match_keyword(&identifier),
                line: id_start_line,
                col: id_start_col,
            });
            identifier.clear();
        }

        // Comments: // skips rest of line
        if ch == '/'
            && current + 1 < chars.len()
            && chars[current + 1] == '/'
        {
            while current < chars.len() && chars[current] != '\n' {
                current += 1;
                col += 1;
            }
            continue;
        }

        let start_line = line;
        let start_col = col;

        match ch {
            '.' => tokens.push(SpannedToken { token: Token::Dot, line: start_line, col: start_col }),
            '(' => tokens.push(SpannedToken { token: Token::LeftParen, line: start_line, col: start_col }),
            ')' => tokens.push(SpannedToken { token: Token::RightParen, line: start_line, col: start_col }),
            '{' => tokens.push(SpannedToken { token: Token::LeftBrace, line: start_line, col: start_col }),
            '}' => tokens.push(SpannedToken { token: Token::RightBrace, line: start_line, col: start_col }),
            '[' => tokens.push(SpannedToken { token: Token::LeftBracket, line: start_line, col: start_col }),
            ']' => tokens.push(SpannedToken { token: Token::RightBracket, line: start_line, col: start_col }),
            ';' => tokens.push(SpannedToken { token: Token::Semicolon, line: start_line, col: start_col }),
            '"' => {
                in_string = true;
                str_start_line = line;
                str_start_col = col;
            }
            ',' => tokens.push(SpannedToken { token: Token::Comma, line: start_line, col: start_col }),
            '+' => tokens.push(SpannedToken { token: Token::Plus, line: start_line, col: start_col }),
            '-' => tokens.push(SpannedToken { token: Token::Minus, line: start_line, col: start_col }),
            '*' => tokens.push(SpannedToken { token: Token::Star, line: start_line, col: start_col }),
            '/' => tokens.push(SpannedToken { token: Token::Slash, line: start_line, col: start_col }),
            '!' => {
                if current + 1 < chars.len() && chars[current + 1] == '=' {
                    tokens.push(SpannedToken { token: Token::BangEqual, line: start_line, col: start_col });
                    current += 1;
                    col += 1;
                }
            }
            '>' => {
                if current + 1 < chars.len() && chars[current + 1] == '=' {
                    tokens.push(SpannedToken { token: Token::GreaterEqual, line: start_line, col: start_col });
                    current += 1;
                    col += 1;
                } else {
                    tokens.push(SpannedToken { token: Token::Greater, line: start_line, col: start_col });
                }
            }
            '<' => {
                if current + 1 < chars.len() && chars[current + 1] == '=' {
                    tokens.push(SpannedToken { token: Token::LessEqual, line: start_line, col: start_col });
                    current += 1;
                    col += 1;
                } else {
                    tokens.push(SpannedToken { token: Token::Less, line: start_line, col: start_col });
                }
            }
            '=' => {
                if current + 1 < chars.len() && chars[current + 1] == '=' {
                    tokens.push(SpannedToken { token: Token::EqualEqual, line: start_line, col: start_col });
                    current += 1;
                    col += 1;
                } else {
                    tokens.push(SpannedToken { token: Token::Equals, line: start_line, col: start_col });
                }
            }
            '\n' => {
                line += 1;
                col = 0;
            }
            _ => {}
        }

        current += 1;
        col += 1;
    }

    if !identifier.is_empty() {
        tokens.push(SpannedToken {
            token: match_keyword(&identifier),
            line: id_start_line,
            col: id_start_col,
        });
    }

    tokens
}
